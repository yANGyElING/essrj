"""Exercise the second DXGI CLI against exact raw scene/input/counter evidence."""
import copy
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


def module(name, file):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(file))
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


normalizer = module('dxgi_normalizer', 'normalize-dxgi.py')
fixtures = module('exact_dxgi_fixtures', 'test-analyze-dxgi.py')


def fixture():
    events, summary = fixtures.fixture()
    monitor = dict(Device=r'\\.\DISPLAY1', RefreshNumerator=60, RefreshDenominator=1,
                   Dpi=96, Foreground=True, Visible=True, Minimized=False)
    metadata = dict(test_pid=7, hwnd=9, qpc_frequency=1000,
                    target_monitor=monitor, target_monitor_after=copy.deepcopy(monitor))
    summary['sidecar_dropped_records'] = 0
    events[0]['input_transport'] = 'registered-native-id'
    for event in events:
        if event.get('event') == 'dxgi_statistics':
            event['source'] = normalizer.SOURCE
    post = next(e for e in events if e.get('event') == 'input_posted')
    post['detail'].update(hwnd=9, message=0x200, wparam=1, x_physical=10, y_physical=20)
    receipt = next(e for e in events if e.get('event') == 'input_received')
    receipt['posted_detail'] = copy.deepcopy(post['detail'])
    receipt['native_input_seq'] = 91
    events.extend([
        dict(event='native_input_begin', seq=91, hwnd=9, pid=7, message=0x200,
             wparam=1, lparam=10 | (20 << 16), qpc=1895),
        dict(event='native_input_end', seq=91, hwnd=9, pid=7, delivered=True, qpc=1905),
    ])
    return metadata, events, summary


class NormalizationTests(unittest.TestCase):
    def test_real_cli_maps_exact_display_and_keeps_diagnostic_status(self):
        metadata, events, summary = fixture()
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / 'metadata.json').write_text(json.dumps(metadata), encoding='utf-8')
            (root / 'summary.json').write_text(json.dumps(summary), encoding='utf-8')
            (root / 'events.jsonl').write_text('\n'.join(map(json.dumps, events)), encoding='utf-8')
            result = subprocess.run([
                sys.executable, str(Path(__file__).with_name('normalize-dxgi.py')),
                str(root / 'metadata.json'), str(root / 'events.jsonl'), str(root / 'summary.json'),
                '--output', str(root / 'normalized.jsonl'), '--report', str(root / 'report.json'),
            ], capture_output=True, text=True, timeout=10)
            self.assertEqual(result.returncode, 0, result.stderr)
            report = json.loads((root / 'report.json').read_text())
            self.assertEqual(report['status'], 'diagnostic_valid')
            self.assertFalse(report['acceptance'])
            self.assertEqual(report['receipt_latency']['max_ms'], 120)
            self.assertEqual(report['post_latency']['max_ms'], 130)
            self.assertIsNone(report['display_missed_refreshes'])

    def test_counter_offset_never_manufactures_a_display_timestamp(self):
        metadata, events, summary = fixture()
        next(e for e in events if e.get('submission_app_frame_id') == 902)['sync_refresh_count'] += 1
        rows, report = normalizer.normalize(metadata, events, summary)
        self.assertFalse(any(e.get('kind') == 'input' for e in rows))
        self.assertFalse(any(e.get('kind') == 'frame' and e['app_frame_id'] == 902 for e in rows))
        self.assertEqual(report['status'], 'missing_evidence')
        self.assertFalse(report['acceptance'])

    def test_native_message_payload_mismatch_invalidates_diagnostic(self):
        metadata, events, summary = fixture()
        next(e for e in events if e.get('event') == 'native_input_begin')['wparam'] = 0
        rows, report = normalizer.normalize(metadata, events, summary)
        self.assertEqual(report['status'], 'missing_evidence')
        self.assertTrue(any(e.get('kind') == 'audit_error' for e in rows))
        self.assertFalse(report['acceptance'])

    def test_sparse_observed_refreshes_remain_unknown_not_missed(self):
        metadata, events, summary = fixture()
        summary['measurement']['start_qpc'] = 900
        stats = next(e for e in events if e.get('submission_app_frame_id') == 902)
        stats['present_refresh_count'] += 59
        stats['sync_refresh_count'] += 59
        _, report = normalizer.normalize(metadata, events, summary)
        self.assertGreater(report['observed_refresh_counter_gaps'], 0)
        self.assertIsNone(report['observed_refresh_counter_misses'])
        self.assertIsNone(report['display_missed_refreshes'])
        self.assertFalse(report['acceptance'])


if __name__ == '__main__':
    unittest.main()
