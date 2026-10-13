"""Synthetic evidence tests; these verify parser behavior, not hardware performance."""
import copy
import csv
import hashlib
import json
import tempfile
import importlib.util
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location('analysis', Path(__file__).with_name('analyze-presentmon.py'))
analysis = importlib.util.module_from_spec(spec)
spec.loader.exec_module(analysis)


def fixture():
    monitor = {'Device': r'\\.\DISPLAY1', 'RefreshNumerator': 60, 'RefreshDenominator': 1, 'Dpi': 96}
    metadata = {'status': 'captured_unvalidated', 'collector_exit_code': 0, 'smoke': False,
                'qpc_frequency': 60000, 'test_pid': 42, 'requested_seconds': 61,
                'presentmon_version': '2.6.0',
                'presentmon_sha256': 'b2a706bc6ad475749e3b7e3409263aa1e6906d45bdcf993f6dbc0f660188f1af',
                'started_qpc': 100000, 'finished_qpc': 3800000,
                'target_monitor': monitor, 'target_monitor_after': copy.deepcopy(monitor)}
    rows, events = [], []
    for i in range(3602):
        revision = i + 1
        qpc = 100000 + i * 1000
        rows.append({'ProcessID': '42', 'SwapChainAddress': '0x123', 'PresentId': str(revision),
                     'CPUStartQPC': str(qpc), 'DisplayLatency': str(1000 / 60),
                     'VidPnSourceId': '0', 'LayerIndex': '0',
                     'DisplayedTime': str(1000 / 60), 'CPUBusy': '2', 'GPUBusy': '1'})
        events.extend([{'kind': 'input', 'input_id': revision, 'interaction': 'scroll', 'revision': revision,
                        'qpc': qpc, 'previous_visible_state': f'view-{i}', 'expected_visible_state': f'view-{revision}'},
                       {'kind': 'frame', 'revision': revision, 'scene_qpc': qpc, 'swapchain': '0x123', 'present_id': revision,
                        'identity_source': 'verified_etw_present_bridge', 'vidpn_source_id': 0, 'layer_index': 0,
                        'visible_state': {'scroll': f'view-{revision}'}}])
    return metadata, rows, events


class EvidenceTests(unittest.TestCase):
    def setUp(self):
        self.metadata, self.rows, self.events = fixture()

    def result(self):
        return analysis.analyze(self.metadata, self.rows, self.events)

    def write_capture(self, directory):
        csv_path = directory / 'presentmon.csv'
        with csv_path.open('w', encoding='utf-8', newline='') as stream:
            writer = csv.DictWriter(stream, fieldnames=list(self.rows[0]))
            writer.writeheader()
            writer.writerows(self.rows)
        sidecar = directory / 'revisions.jsonl'
        sidecar.write_text('\n'.join(json.dumps(event) for event in self.events), encoding='utf-8')
        self.metadata['presentmon_csv_sha256'] = hashlib.sha256(csv_path.read_bytes()).hexdigest()
        self.metadata['revision_sidecar_sha256'] = hashlib.sha256(sidecar.read_bytes()).hexdigest()
        (directory / 'metadata.json').write_text(json.dumps(self.metadata), encoding='utf-8')

    def test_capture_files_verify_and_pass(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            self.write_capture(directory)
            self.assertEqual(analysis.load_capture(directory)['status'], 'pass')

    def test_modified_csv_is_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            self.write_capture(directory)
            with (directory / 'presentmon.csv').open('a', encoding='utf-8') as stream:
                stream.write('\n')
            with self.assertRaises(analysis.MissingEvidence):
                analysis.load_capture(directory)

    def test_modified_sidecar_is_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            self.write_capture(directory)
            with (directory / 'revisions.jsonl').open('a', encoding='utf-8') as stream:
                stream.write('\n')
            with self.assertRaises(analysis.MissingEvidence):
                analysis.load_capture(directory)

    def test_valid_displayed_revision_passes(self):
        result = self.result()
        self.assertEqual(result['status'], 'pass', result)
        self.assertEqual(result['missed_refreshes'], 0)
        self.assertAlmostEqual(result['interactions']['scroll']['p99_ms'], 1000 / 60)

    def test_final_pending_input_refreshes_are_not_cut_off(self):
        self.rows[-1]['DisplayLatency'] = '50'
        self.rows[-2]['DisplayedTime'] = '50'
        result = self.result()
        self.assertEqual(result['status'], 'fail', result)
        self.assertEqual(result['missed_refreshes'], 2)
        self.assertAlmostEqual(result['displayed_gap_max_ms'], 50)

    def test_latency_above_three_periods_fails(self):
        self.rows[100]['DisplayLatency'] = '70'
        result = self.result()
        self.assertEqual(result['status'], 'fail', result)
        self.assertGreater(result['interactions']['scroll']['max_ms'], 50)

    def test_missed_cadence_fails_even_with_fast_inputs(self):
        # Hide two actual displayed frames while preserving their input-to-visible evidence:
        # co-displayed frames cannot create an artificial extra scanout.
        for i in (100, 101):
            self.rows[i]['DisplayLatency'] = str((103 - i) * 1000 / 60)
        self.assertEqual(self.result()['status'], 'fail')

    def test_empty_samples_never_pass(self):
        self.rows.clear()
        self.assertEqual(self.result()['status'], 'pending')

    def test_cpu_paint_alone_never_passes(self):
        for event in self.events:
            if event['kind'] == 'frame':
                event['identity_source'] = 'cpu_paint'
        self.assertEqual(self.result()['status'], 'pending')

    def test_old_visible_content_never_passes(self):
        self.events[1]['visible_state']['scroll'] = 'view-0'
        self.assertEqual(self.result()['status'], 'pending')

    def test_missing_display_timing_never_passes(self):
        del self.rows[0]['DisplayLatency']
        self.assertEqual(self.result()['status'], 'pending')

    def test_no_displayed_frame_never_passes(self):
        for row in self.rows:
            row['DisplayedTime'] = '0'
        self.assertEqual(self.result()['status'], 'pending')

    def test_missing_target_refresh_never_passes(self):
        del self.metadata['target_monitor']['RefreshNumerator']
        self.assertEqual(self.result()['status'], 'pending')

    def test_unrelated_pid_never_passes(self):
        self.rows[0]['ProcessID'] = '43'
        self.assertEqual(self.result()['status'], 'pending')

    def test_smoke_cannot_pass(self):
        self.metadata['smoke'] = True
        self.assertEqual(self.result()['status'], 'pending')

    def test_long_idle_gap_cannot_pass_cadence(self):
        self.events = [event for event in self.events if event['kind'] == 'frame' or event['input_id'] % 100 == 0]
        self.assertEqual(self.result()['status'], 'pending')

    def test_short_activity_cannot_pass(self):
        self.events = self.events[:100]
        self.assertEqual(self.result()['status'], 'pending')

    def test_duplicate_present_id_is_ambiguous(self):
        self.rows[1]['PresentId'] = self.rows[0]['PresentId']
        self.assertEqual(self.result()['status'], 'pending')

    def test_na_is_an_undisplayed_frame(self):
        self.rows.append(dict(self.rows[-1], PresentId='9999', DisplayedTime='NA', DisplayLatency='NA'))
        result = self.result()
        self.assertEqual(result['status'], 'pass', result)
        self.assertEqual(result['undisplayed_frames'], 1)

    def test_dxgi_count_is_not_an_etw_identity(self):
        self.events[1]['identity_source'] = 'dxgi_get_last_present_count'
        self.assertEqual(self.result()['status'], 'pending')

    def test_stale_input_is_pending(self):
        self.events[0]['qpc'] = 99000
        self.assertEqual(self.result()['status'], 'pending')

    def test_stale_display_is_pending(self):
        self.rows[0]['CPUStartQPC'] = '1000'
        self.assertEqual(self.result()['status'], 'pending')

    def test_missing_gpu_is_pending(self):
        for row in self.rows:
            del row['GPUBusy']
        self.assertEqual(self.result()['status'], 'pending')

    def test_unknown_collector_cannot_pass(self):
        self.metadata['presentmon_sha256'] = 'unverified'
        self.assertEqual(self.result()['status'], 'pending')

    def test_missing_display_tuple_cannot_pass(self):
        del self.rows[0]['LayerIndex']
        self.assertEqual(self.result()['status'], 'pending')

    def test_old_frames_cannot_fill_missing_updates(self):
        # An old picture presented in between real updates must not hide cadence loss.
        self.rows[100]['DisplayLatency'] = '50'
        self.rows[101]['DisplayLatency'] = str(1000 / 30)
        for i in (100, 101):
            self.rows.append(dict(self.rows[i], PresentId=str(9999+i), DisplayLatency=str(1000/60)))
        result = self.result()
        self.assertEqual(result['status'], 'fail', result)
        self.assertGreater(result['missed_refreshes'], 0)

    def test_missing_scene_time_cannot_pass(self):
        del self.events[1]['scene_qpc']
        self.assertEqual(self.result()['status'], 'pending')

    def test_scene_after_display_cannot_pass(self):
        self.events[1]['scene_qpc'] += 2000
        self.assertEqual(self.result()['status'], 'pending')

    def test_scene_before_input_cannot_pass(self):
        self.events[1]['scene_qpc'] -= 1
        self.assertEqual(self.result()['status'], 'pending')

    def test_fractional_qpc_cannot_pass(self):
        self.events[0]['qpc'] = 100000.5
        self.assertEqual(self.result()['status'], 'pending')

    def test_negative_gpu_time_cannot_pass(self):
        self.rows[0]['GPUBusy'] = '-1'
        self.assertEqual(self.result()['status'], 'pending')

    def test_offscreen_evidence_cannot_replace_display_bridge(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            self.write_capture(directory)
            (directory / 'revisions.jsonl').unlink()
            sample = {'event': 'sentinel_sample', 'sample': {'bits_valid': True, 'locator_valid': True,
                      'sentinel_revision': 1, 'evidence_source': 'printwindow_offscreen_surface'}}
            sentinel = directory / 'sentinel.jsonl'
            sentinel.write_text(json.dumps(sample), encoding='utf-8')
            self.metadata['sentinel_sha256'] = hashlib.sha256(sentinel.read_bytes()).hexdigest()
            (directory / 'metadata.json').write_text(json.dumps(self.metadata), encoding='utf-8')
            result = analysis.load_capture(directory)
            self.assertEqual(result['status'], 'pending')
            self.assertFalse(result['native_diagnostics']['proves_visible_display'])
            self.assertEqual(result['native_diagnostics']['decoded_sentinel_samples'], 1)

    def test_offscreen_frame_identity_cannot_pass(self):
        self.events[1]['identity_source'] = 'printwindow_offscreen_surface'
        self.assertEqual(self.result()['status'], 'pending')

    def test_invalid_native_artifact_hash_is_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            self.write_capture(directory)
            (directory / 'probe-events.jsonl').write_text('{}', encoding='utf-8')
            self.metadata['probe_sidecar_sha256'] = 'incorrect'
            (directory / 'metadata.json').write_text(json.dumps(self.metadata), encoding='utf-8')
            with self.assertRaises(analysis.MissingEvidence):
                analysis.load_capture(directory)

    def test_artifact_copy_failure_cannot_pass(self):
        self.metadata['artifact_errors'] = ['incomplete sidecar copy']
        self.assertEqual(self.result()['status'], 'pending')

    def test_native_drop_or_unmatched_inputs_invalidates_bridge(self):
        for details in ({'sidecar_dropped_records': 1}, {'unmatched_inputs': [{'seq': 1}]},
                        {'runtime_error': 'warmup failed'}, {'probe_errors': ['input error']}):
            with self.subTest(details=details), tempfile.TemporaryDirectory() as temporary:
                directory = Path(temporary)
                self.write_capture(directory)
                summary = {'pid': 42, 'qpc_frequency': 60000, 'sidecar_dropped_records': 0,
                           'unmatched_inputs': [], 'runtime_error': None, 'probe_errors': []}
                summary.update(details)
                path = directory / 'probe-summary.json'
                path.write_text(json.dumps(summary), encoding='utf-8')
                self.metadata['probe_summary_sha256'] = hashlib.sha256(path.read_bytes()).hexdigest()
                (directory / 'metadata.json').write_text(json.dumps(self.metadata), encoding='utf-8')
                self.assertEqual(analysis.load_capture(directory)['status'], 'pending')

    def test_native_sidecar_without_final_summary_cannot_pass(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            self.write_capture(directory)
            sidecar = directory / 'probe-events.jsonl'
            sidecar.write_text(json.dumps({'event': 'metadata', 'pid': 42, 'qpc_frequency': 60000}), encoding='utf-8')
            self.metadata['probe_sidecar_sha256'] = hashlib.sha256(sidecar.read_bytes()).hexdigest()
            (directory / 'metadata.json').write_text(json.dumps(self.metadata), encoding='utf-8')
            self.assertEqual(analysis.load_capture(directory)['status'], 'pending')

    def test_monitor_changed_cannot_pass(self):
        self.metadata['target_monitor_after']['Device'] = r'\\.\DISPLAY2'
        self.assertEqual(self.result()['status'], 'pending')


class AppFrameTests(EvidenceTests):
    def setUp(self):
        super().setUp()
        self.metadata.update(hwnd=123, synthetic_fixture=True)
        for i, row in enumerate(self.rows, 1):
            row.update(AppFrameId=str(i), FrameId=str(i), PresentId='0')
        for frame in self.events:
            if frame['kind'] == 'frame':
                frame.update(identity_source='verified_presentmon_app_frame', pid=42, app_frame_id=frame['revision'], frame_id=frame['revision'],
                             hwnd=123, provider_enabled_keywords=0x21, hresult=0, present_start_write_status=0,
                             frame_type_write_status=0, present_end_write_status=0, qpc_before=frame['scene_qpc'], qpc_after=frame['scene_qpc'] + 1,
                             pane_states_complete=True, marker_geometry={'source': 'exact_scene_quads'},
                             pane_states=[{'pane_id': 1, 'geometry': {'x': 0, 'y': 12, 'width': 100, 'height': 100, 'client_width': 100, 'client_height': 112, 'scale_factor': 1}, 'content_signature': 1,
                                           'selection_signature': 0, 'display_offset': 1, 'columns': 80, 'rows': 24}])

    # Existing kernel-specific tests apply to the legacy fixture, not this schema.
    def test_duplicate_present_id_is_ambiguous(self):
        self.rows[1]['AppFrameId'] = self.rows[0]['AppFrameId']
        self.rows[1]['FrameId'] = self.rows[0]['FrameId']
        self.assertEqual(self.result()['status'], 'pending')

    def test_missing_display_tuple_cannot_pass(self):
        del self.rows[0]['AppFrameId']
        self.assertEqual(self.result()['status'], 'pending')

    def test_na_is_an_undisplayed_frame(self):
        self.rows.append(dict(self.rows[-1], AppFrameId='9999', FrameId='9999', DisplayedTime='NA', DisplayLatency='NA'))
        self.assertEqual(self.result()['status'], 'pass')

    def test_old_frames_cannot_fill_missing_updates(self):
        self.rows[100]['DisplayLatency'] = '50'
        self.rows[101]['DisplayLatency'] = str(1000 / 30)
        self.assertEqual(self.result()['status'], 'fail')

    def test_zero_app_id_rejected(self):
        self.rows[0]['AppFrameId'] = self.rows[0]['FrameId'] = '0'
        self.assertEqual(self.result()['status'], 'pending')

    def test_frame_id_must_equal_app_id(self):
        self.rows[0]['FrameId'] = '9999'
        self.assertEqual(self.result()['status'], 'pending')

    def test_disabled_markers_rejected_even_with_receipt(self):
        self.events[1]['provider_enabled_keywords'] = 0
        self.assertEqual(self.result()['status'], 'pending')

    def test_missing_geometry_rejected(self):
        self.events[1]['pane_states'][0].pop('geometry')
        self.assertEqual(self.result()['status'], 'pending')

    def test_other_hwnd_rejected(self):
        self.events[3]['hwnd'] = 456
        self.assertEqual(self.result()['status'], 'pending')

    def test_audit_error_cannot_pass(self):
        self.events.append({'kind': 'audit_error', 'reason': 'unreceived post'})
        self.assertEqual(self.result()['status'], 'pending')

    def test_missing_native_receipt_rejected(self):
        self.events[1]['app_frame_id'] = self.events[1]['frame_id'] = 9999
        self.assertEqual(self.result()['status'], 'pending')


class NormalizationTests(unittest.TestCase):
    def setUp(self):
        spec = importlib.util.spec_from_file_location('normalization', Path(__file__).with_name('normalize-native.py'))
        self.n = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.n)
        self.meta = {'test_pid': 42, 'qpc_frequency': 1000, 'panes': 1, 'hwnd': 123}
        self.summary = {'pid': 42, 'qpc_frequency': 1000, 'sidecar_dropped_records': 0}
        self.rows = []
        self.events = []
        for i, tick in enumerate((10, 30), 1):
            pane = {'pane_id': 1, 'display_offset': i, 'content_signature': i, 'selection_signature': 0, 'columns': 80, 'rows': 24, 'top_row_anchor': [1, 1, 100-i],
                    'geometry': {'x': 0, 'y': 12, 'width': 100, 'height': 100, 'client_width': 100, 'client_height': 112, 'scale_factor': 1}}
            scene = {'event': 'scene_paint', 'frame_id': i, 'sentinel_revision': i, 'qpc': tick, 'scale_factor': 1,
                     'pane_states_complete': True, 'pane_states': [pane], 'latest_receipt_seq': i - 1}
            self.rows.append({'ProcessID': '42', 'SwapChainAddress': '0x123', 'AppFrameId': str(i), 'FrameId': str(i), 'PresentId': '0', 'CPUStartQPC': str(tick), 'DisplayLatency': '1', 'DisplayedTime': '10'})
            self.events.extend([scene, {'event': 'native_bind', 'scene_id': i, 'hwnd': 123, 'scene': copy.deepcopy(scene), 'marker_geometry': {'source': 'exact_scene_quads'}},
                                {'event': 'native_present', 'scene_id': i, 'app_frame_id': i, 'pid': 42, 'tid': 1, 'hwnd': 123, 'swapchain': '0x123',
                                 'hresult': 0, 'qpc_before': tick + 1, 'qpc_after': tick + 2, 'provider_enabled_keywords': 0x21,
                                 'present_start_write_status': 0, 'frame_type_write_status': 0, 'present_end_write_status': 0}])
        self.events.append({'event': 'metadata', 'pid': 42, 'qpc_frequency': 1000, 'panes': 1})
        self.events.append({'event': 'viewport_target', 'seq': 1, 'pane_id': 1, 'qpc': 21, 'top_row_anchor': [1, 1, 98]})
        self.events.extend([{'event': 'input_posted', 'seq': 1, 'action': 'wheel', 'qpc': 19},
                            {'event': 'input_received', 'seq': 1, 'action': 'wheel', 'qpc': 20, 'matching_candidates': 1}])

    def result(self):
        return self.n.normalize(self.meta, self.rows, self.events, self.summary)

    def test_offset_drift_without_an_applied_viewport_intent_never_counts_as_input(self):
        self.events = [e for e in self.events if e.get('event') != 'viewport_target']
        self.events[3]['pane_states'][0]['content_signature'] = 1
        self.events[3]['pane_states'][0]['top_row_anchor'] = [1, 1, 99]
        self.events[4]['scene'] = copy.deepcopy(self.events[3])
        self.assertFalse(any(e['kind'] == 'input' for e in self.result()))

    def test_scrollbar_motion_is_validated_as_viewport_movement(self):
        for event in self.events:
            if event.get('event') in ('input_posted', 'input_received'):
                event['action'] = 'move'
                event['detail'] = {'dragging': True, 'gesture': 'scrollbar'}
        result = self.result()
        self.assertFalse(any(e['kind'] == 'audit_error' for e in result), result)
        self.assertEqual([e['interaction'] for e in result if e['kind'] == 'input'], ['scroll'])

    def test_undisplayed_intermediate_scene_does_not_hide_the_actual_response(self):
        self.rows[1]['DisplayedTime'] = 'NA'
        self.rows[1]['DisplayLatency'] = 'NA'
        scene = copy.deepcopy(self.events[3])
        scene.update(frame_id=3, sentinel_revision=3, qpc=32)
        scene['pane_states'][0]['content_signature'] = 42
        present = copy.deepcopy(self.events[5])
        present.update(scene_id=3, app_frame_id=3, qpc_before=33, qpc_after=34)
        self.rows.append(dict(self.rows[0], AppFrameId='3', FrameId='3', CPUStartQPC='33'))
        self.events.extend([scene, {'event': 'native_bind', 'scene_id': 3, 'hwnd': 123,
                                   'scene': copy.deepcopy(scene), 'marker_geometry': {'source': 'exact_scene_quads'}}, present])
        result = self.result()
        self.assertFalse(any(e['kind'] == 'audit_error' for e in result), result)
        self.assertEqual([e['revision'] for e in result if e['kind'] == 'input'], [3])

    def test_wrong_pane_or_row_target_is_not_a_response(self):
        for wrong in ({'pane_id': 2}, {'top_row_anchor': [1, 1, 999]}):
            original = copy.deepcopy(self.events)
            next(e for e in self.events if e.get('event') == 'viewport_target').update(wrong)
            self.assertFalse(any(e['kind'] == 'input' for e in self.result()))
            self.events = original

    def test_native_queue_wait_is_included_in_input_latency_origin(self):
        next(e for e in self.events if e.get('event') == 'input_posted')['qpc'] = 11
        inputs = [e for e in self.result() if e.get('kind') == 'input']
        self.assertEqual(len(inputs), 1)
        self.assertEqual(inputs[0]['qpc'], 11)
        self.assertEqual(inputs[0]['dispatch_qpc'], 20)
        self.assertEqual(inputs[0]['revision'], 2)

    def test_exact_changed_offset_maps(self):
        result = self.result()
        self.assertFalse(any(e['kind'] == 'audit_error' for e in result), result)
        self.assertEqual([e['revision'] for e in result if e['kind'] == 'input'], [2])

    def test_content_change_without_scroll_cannot_map_wheel(self):
        self.events[3]['pane_states'][0]['display_offset'] = 1
        self.events[3]['pane_states'][0]['top_row_anchor'] = [1, 1, 99]
        self.events[4]['scene'] = copy.deepcopy(self.events[3])
        self.assertTrue(any(e['kind'] == 'audit_error' for e in self.result()))

    def test_later_receipt_prevents_convenient_next_frame(self):
        self.events.extend([{'event': 'input_posted', 'seq': 2, 'action': 'down', 'qpc': 24},
                            {'event': 'input_received', 'seq': 2, 'action': 'down', 'qpc': 25, 'matching_candidates': 1}])
        result = self.result()
        self.assertTrue(any(e['kind'] == 'audit_error' for e in result))
        self.assertTrue(any(e['kind'] == 'control' for e in result))

    def test_unreceived_post_is_retained(self):
        self.events.pop()
        self.assertTrue(any(e.get('post', {}).get('seq') == 1 for e in self.result() if e['kind'] == 'audit_error'))

    def test_previous_cpu_scene_without_display_cannot_be_baseline(self):
        self.rows[0]['DisplayedTime'] = 'NA'
        self.assertTrue(any(e['kind'] == 'audit_error' for e in self.result()))

    def test_missing_marker_within_capture_is_an_error(self):
        self.rows.pop()
        self.assertTrue(any('lacks exact CSV' in e.get('reason', '') for e in self.result()))

    def test_warm_native_present_outside_capture_is_preserved(self):
        self.meta.update(started_qpc=15, finished_qpc=40)
        self.rows.pop(0)
        result = self.result()
        self.assertTrue(any(e['kind'] == 'native_outside_capture' for e in result))
        self.assertFalse(any('lacks exact CSV' in e.get('reason', '') for e in result))

    def test_repeated_scene_new_present_does_not_create_visible_update(self):
        self.events[3]['pane_states'] = copy.deepcopy(self.events[0]['pane_states'])
        self.events[4]['scene'] = copy.deepcopy(self.events[3])
        self.assertFalse(any(e['kind'] == 'input' for e in self.result()))
        self.assertTrue(any(e['kind'] == 'audit_error' for e in self.result()))


    def test_hashed_normalized_rows_must_replay_raw_native_artifacts(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            metadata = fixture()[0]
            metadata.update(self.meta, started_qpc=0, finished_qpc=100)
            rows = [dict(row, CPUBusy='2', GPUBusy='1') for row in self.rows]
            result = self.n.normalize(metadata, rows, self.events, self.summary)
            with (directory / 'presentmon.csv').open('w', encoding='utf-8', newline='') as stream:
                writer = csv.DictWriter(stream, fieldnames=list(rows[0]))
                writer.writeheader()
                writer.writerows(rows)
            (directory / 'probe-summary.json').write_text(json.dumps(self.summary), encoding='utf-8')
            (directory / 'probe-events.jsonl').write_text('\n'.join(map(json.dumps, self.events)), encoding='utf-8')
            for name, key in [('presentmon.csv', 'presentmon_csv_sha256'), ('probe-events.jsonl', 'probe_sidecar_sha256'), ('probe-summary.json', 'probe_summary_sha256')]:
                metadata[key] = hashlib.sha256((directory / name).read_bytes()).hexdigest()
            def analyze_result():
                (directory / 'revisions.jsonl').write_text('\n'.join(map(json.dumps, result)), encoding='utf-8')
                metadata['revision_sidecar_sha256'] = hashlib.sha256((directory / 'revisions.jsonl').read_bytes()).hexdigest()
                (directory / 'metadata.json').write_text(json.dumps(metadata), encoding='utf-8')
                return analysis.load_capture(directory)
            report = analyze_result()
            self.assertFalse(any('differs from replay' in reason for reason in report['reasons']), report)
            result[0]['visible_state']['scroll'] = 'invented-signature'
            self.assertTrue(any('differs from replay' in reason for reason in analyze_result()['reasons']))

    def test_bound_scene_mismatch_is_rejected(self):
        self.events[4]['scene']['pane_states'][0]['selection_signature'] = 123
        self.assertTrue(any(e['kind'] == 'audit_error' for e in self.result()))


if __name__ == '__main__':
    unittest.main()
