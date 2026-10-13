import copy
import importlib.util
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location('dxgi', Path(__file__).with_name('analyze-dxgi.py'))
dxgi = importlib.util.module_from_spec(spec)
spec.loader.exec_module(dxgi)


def fixture():
    meta = dict(event='metadata', pid=7, qpc_frequency=1000, panes=1)
    summary = dict(pid=7, qpc_frequency=1000, status='captured_unvalidated',
                   measurement=dict(start_qpc=1100, end_qpc=66100, actual_duration_seconds=65,
                                    load_valid=True, output_converged=True))
    events = [meta]
    for index, (count, qpc) in enumerate(((51, 1000), (52, 2000)), 1):
        geom = dict(x=0, y=0, width=800, height=600, client_width=800, client_height=600, scale_factor=1)
        pane = dict(pane_id=1, content_signature=1, selection_signature=index, display_offset=0,
                    columns=80, rows=30, geometry=geom, top_row_anchor=[0, 1, index])
        scene = dict(event='scene_paint', frame_id=index, sentinel_revision=index, qpc=qpc,
                     pane_states_complete=True, pane_states=[pane], scale_factor=1,
                     latest_receipt_seq=0 if index == 1 else 91)
        events.extend([scene, dict(event='native_bind', scene_id=index, hwnd=9, scene=copy.deepcopy(scene), marker_geometry={'valid': True})])
        stats = dict(event='dxgi_statistics', pid=7, tid=4, hwnd=9, swapchain='0xaa',
                     submission_app_frame_id=900 + index, last_present_count=count,
                     displayed_present_count=count, count_status=0, statistics_status=0,
                     present_refresh_count=100 + index, sync_refresh_count=100 + index,
                     sync_qpc_time=qpc + 20, qpc=qpc + 30)
        present = dict(event='native_present', pid=7, tid=4, hwnd=9, swapchain='0xaa', app_frame_id=900 + index,
                       scene_id=index, hresult=0, qpc_before=qpc + 5, qpc_after=qpc + 10, qpc=qpc + 31)
        events.extend([stats, present])
    events.extend([dict(event='input_posted', seq=91, action='move', qpc=1890, detail={'gesture': 'select'}),
                   dict(event='input_received', seq=91, action='move', qpc=1900, matching_candidates=1,
                        detail={'dragging': True}, posted_detail={'gesture': 'select'})])
    return events, summary


class ExactDxgiTests(unittest.TestCase):
    def test_registered_native_scope_matches_identity_and_original_payload(self):
        events, summary = fixture()
        events[0]['input_transport'] = 'registered-native-id'
        post = next(e for e in events if e.get('event') == 'input_posted')
        post['detail'].update(hwnd=9, message=0x200, wparam=1, x_physical=10, y_physical=20)
        receipt = next(e for e in events if e.get('event') == 'input_received')
        receipt['native_input_seq'] = 91
        events.extend([dict(event='native_input_begin', seq=91, hwnd=9, pid=7, message=0x200,
                            wparam=1, lparam=10 | (20 << 16), qpc=1895),
                       dict(event='native_input_end', seq=91, hwnd=9, pid=7, delivered=True, qpc=1905)])
        self.assertTrue(dxgi.analyze(events, summary)['valid_capture'])
        for field, value in (('native_input_seq', 92),):
            altered = copy.deepcopy(events)
            next(e for e in altered if e.get('event') == 'input_received')[field] = value
            self.assertFalse(dxgi.analyze(altered, summary)['valid_capture'])
        for field, value in (('pid', 8), ('hwnd', 10), ('message', 0x20a), ('wparam', 0), ('lparam', 0), ('qpc', 1901)):
            with self.subTest(field=field):
                altered = copy.deepcopy(events)
                next(e for e in altered if e.get('event') == 'native_input_begin')[field] = value
                self.assertFalse(dxgi.analyze(altered, summary)['valid_capture'])
        altered = copy.deepcopy(events)
        next(e for e in altered if e.get('event') == 'input_posted')['detail']['x_physical'] = 'invalid'
        self.assertFalse(dxgi.analyze(altered, summary)['valid_capture'])

    def test_same_swapchain_count_is_not_app_id_or_kernel_present_id(self):
        events, summary = fixture()
        result = dxgi.analyze(events, summary)
        self.assertTrue(result['valid_capture'], result['errors'])
        self.assertFalse(result['r6_pass'])
        sample = result['input_samples'][0]
        self.assertEqual(sample['app_frame_id'], 902)
        self.assertEqual(sample['display_qpc'], 2020)
        self.assertEqual(sample['latency_ms'], 130)
        self.assertEqual(sample['dispatch_to_display_ms'], 120)
        self.assertEqual(sample['post_to_dispatch_ms'], 10)
        self.assertEqual(result['metrics']['selection']['input_to_display']['max_ms'], 130)
        self.assertEqual(result['display_observations'][-1]['swapchain_present_count'], 52)

    def test_post_after_dispatch_is_not_a_latency_sample(self):
        events, summary = fixture()
        next(e for e in events if e.get('event') == 'input_posted')['qpc'] = 1901
        result = dxgi.analyze(events, summary)
        self.assertFalse(result['valid_capture'])
        self.assertEqual(result['input_samples'], [])
        self.assertIn('input post/dispatch chronology invalid', result['errors'])

    def test_cpu_present_time_is_never_substituted_for_missing_display_time(self):
        events, summary = fixture()
        next(e for e in events if e.get('submission_app_frame_id') == 902)['sync_qpc_time'] = 0
        result = dxgi.analyze(events, summary)
        self.assertEqual(result['input_samples'], [])
        self.assertFalse(result['valid_capture'])
        self.assertEqual(result['unresolved_statistics'], 1)

    def test_refresh_offset_is_unknown_without_interpolation(self):
        events, summary = fixture()
        next(e for e in events if e.get('submission_app_frame_id') == 902)['sync_refresh_count'] += 1
        result = dxgi.analyze(events, summary)
        self.assertFalse(result['valid_capture'])
        self.assertEqual(result['input_samples'], [])
        self.assertEqual(result['unobserved_submissions'], [902])

    def test_repeated_stats_do_not_create_duplicate_display_frames(self):
        events, summary = fixture()
        # A later submission reports the same displayed count while the new
        # frame remains queued. It cannot manufacture a new visible scene.
        stats = copy.deepcopy(next(e for e in events if e.get('submission_app_frame_id') == 902))
        stats.update(submission_app_frame_id=903, last_present_count=53, qpc=2040)
        present = copy.deepcopy(next(e for e in events if e.get('app_frame_id') == 902))
        present.update(app_frame_id=903, qpc_before=2031, qpc_after=2035, qpc=2041)
        events.extend([stats, present])
        result = dxgi.analyze(events, summary)
        self.assertEqual(result['observed_displayed_presents'], 2)
        self.assertEqual(result['unobserved_submissions'], [903])
        self.assertEqual(len(result['input_samples']), 1)

    def test_source_scene_mismatch_and_counter_reset_fail_validation(self):
        for change in ('binding', 'counter'):
            with self.subTest(change=change):
                events, summary = fixture()
                if change == 'binding':
                    next(e for e in events if e.get('event') == 'native_bind' and e['scene_id'] == 2)['scene']['pane_states'][0]['selection_signature'] = 99
                else:
                    next(e for e in events if e.get('submission_app_frame_id') == 902)['present_refresh_count'] = 98
                    next(e for e in events if e.get('submission_app_frame_id') == 902)['sync_refresh_count'] = 98
                self.assertFalse(dxgi.analyze(events, summary)['valid_capture'])

    def test_unchanged_selection_cannot_count_as_input_response(self):
        events, summary = fixture()
        for e in events:
            if e.get('event') == 'scene_paint' and e['frame_id'] == 2:
                e['pane_states'][0]['selection_signature'] = 1
            elif e.get('event') == 'native_bind' and e['scene_id'] == 2:
                e['scene']['pane_states'][0]['selection_signature'] = 1
        result = dxgi.analyze(events, summary)
        self.assertEqual(result['input_samples'], [])
        self.assertEqual(len(result['missing_inputs']), 1)

    def test_failed_capture_preserves_samples_but_cannot_pass(self):
        events, summary = fixture()
        summary.update(status='failed', probe_errors=[{'error': 'focus changed'}])
        result = dxgi.analyze(events, summary)
        self.assertFalse(result['valid_capture'])
        self.assertEqual(len(result['input_samples']), 1)
        self.assertFalse(result['r6_pass'])

    def test_short_or_low_load_capture_cannot_pass(self):
        for field, value in (('actual_duration_seconds', 5), ('load_valid', False), ('output_converged', False)):
            with self.subTest(field=field):
                events, summary = fixture()
                summary['measurement'][field] = value
                self.assertFalse(dxgi.analyze(events, summary)['valid_capture'])

    def test_background_content_changes_do_not_fake_scroll_target(self):
        events, summary = fixture()
        for e in events:
            if e.get('event') in ('input_posted', 'input_received'):
                e['action'] = 'wheel'
            if e.get('event') == 'scene_paint' and e['frame_id'] == 2:
                e['pane_states'][0]['content_signature'] = 88
                e['pane_states'][0]['display_offset'] = 3
            if e.get('event') == 'native_bind' and e['scene_id'] == 2:
                e['scene']['pane_states'][0]['content_signature'] = 88
                e['scene']['pane_states'][0]['display_offset'] = 3
        result = dxgi.analyze(events, summary)
        self.assertEqual(result['input_samples'], [])
        events.append(dict(event='viewport_target', seq=91, qpc=1950, pane_id=1, top_row_anchor=[0, 1, 2]))
        result = dxgi.analyze(events, summary)
        self.assertEqual(result['metrics']['scroll']['samples'], 1)


if __name__ == '__main__':
    unittest.main()
