"""Workload validity is separate from synthetic display evidence."""
import copy
import importlib.util
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location('workload_analysis', Path(__file__).with_name('analyze-presentmon.py'))
analysis = importlib.util.module_from_spec(spec)
spec.loader.exec_module(analysis)


class WorkloadTests(unittest.TestCase):
    def fixture(self):
        metadata = [{'event': 'metadata', 'continuous': True, 'panes': 2}]
        rate = 1048576 + 65536
        summary = {'qpc_frequency': 1000, 'measurement_start_qpc': 1000,
                   'measurement': {'continuous': True, 'pane_count': 2, 'actual_duration_seconds': 60,
                                   'start_qpc': 1000, 'end_qpc': 61000, 'output_converged': True,
                                   'load_valid': True, 'burst_bytes': 65536,
                                   'parsed_interval_bytes_per_pane': [rate * 60, rate * 60],
                                   'parsed_bytes_per_second_per_pane': [rate, rate],
                                   'active_burst_count_per_pane': [60, 60]}}
        return metadata, summary

    def test_valid_active_load(self):
        self.assertEqual(analysis.native_load_reasons(*self.fixture()), [])

    def test_backpressure_cannot_pass_even_after_all_bytes_converge(self):
        metadata, summary = self.fixture()
        summary['measurement']['parsed_interval_bytes_per_pane'][1] = 524288 * 60
        summary['measurement']['parsed_bytes_per_second_per_pane'][1] = 524288
        self.assertIn('below required 1MiB/s', analysis.native_load_reasons(metadata, summary)[0])

    def test_missing_bursts_cannot_pass(self):
        metadata, summary = self.fixture()
        summary['measurement']['active_burst_count_per_pane'][0] = 1
        self.assertIn('lacks recurring', analysis.native_load_reasons(metadata, summary)[0])

    def test_unsupported_or_missing_evidence_cannot_pass(self):
        for field in ('continuous', 'pane_count', 'start_qpc', 'actual_duration_seconds',
                      'parsed_interval_bytes_per_pane', 'burst_bytes', 'load_valid'):
            metadata, summary = self.fixture()
            del summary['measurement'][field]
            self.assertTrue(analysis.native_load_reasons(metadata, summary), field)

    def test_static_case_requires_explicit_static_evidence(self):
        metadata, summary = self.fixture()
        metadata[0]['continuous'] = False
        self.assertTrue(analysis.native_load_reasons(metadata, summary))
        summary['measurement']['continuous'] = False
        self.assertEqual(analysis.native_load_reasons(metadata, summary), [])

    def test_rate_cannot_be_forged_independently_of_actual_count(self):
        metadata, summary = self.fixture()
        summary['measurement']['parsed_interval_bytes_per_pane'][0] = 1
        self.assertIn('differs from actual', analysis.native_load_reasons(metadata, summary)[0])

    def test_measurement_cannot_use_settling_period_to_hide_shortfall(self):
        metadata, summary = self.fixture()
        summary['measurement']['actual_duration_seconds'] = 65
        self.assertIn('differs from QPC', analysis.native_load_reasons(metadata, summary)[0])


if __name__ == '__main__':
    unittest.main()
