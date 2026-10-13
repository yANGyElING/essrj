"""Validate displayed-frame evidence; never treats CPU paint/Present calls as scanout.
See docs/terminal-performance-validation.md for the required sidecar contract.
"""
import argparse
import csv
import hashlib
import importlib.util
import json
import math
import re
from pathlib import Path


class MissingEvidence(ValueError):
    pass


def number(value, label):
    try:
        result = float(value)
    except (TypeError, ValueError):
        raise MissingEvidence(f"missing/invalid {label}") from None
    if not math.isfinite(result):
        raise MissingEvidence(f"non-finite {label}")
    return result


def integer(value, label):
    if isinstance(value, bool) or not isinstance(value, (str, int)) or not re.fullmatch(r'-?[0-9]+', str(value)):
        raise MissingEvidence(f'missing/invalid integer {label}')
    return int(value)


def address(value):
    try:
        return int(str(value), 0) if str(value).lower().startswith('0x') else int(value)
    except (TypeError, ValueError):
        raise MissingEvidence('missing/invalid swapchain') from None


def display_key(record, csv_row=False):
    fields = ('SwapChainAddress', 'VidPnSourceId', 'LayerIndex', 'PresentId') if csv_row else (
        'swapchain', 'vidpn_source_id', 'layer_index', 'present_id')
    return (address(record.get(fields[0])),) + tuple(integer(record.get(field), field) for field in fields[1:])


def app_key(record, csv_row=False):
    pid = integer(record.get('ProcessID' if csv_row else 'pid'), 'app PID')
    swapchain = address(record.get('SwapChainAddress' if csv_row else 'swapchain'))
    app_id = integer(record.get('AppFrameId' if csv_row else 'app_frame_id'), 'AppFrameId')
    frame_id = integer(record.get('FrameId' if csv_row else 'frame_id'), 'FrameId')
    if pid <= 0 or swapchain <= 0:
        raise MissingEvidence('AppFrameId bridge requires positive PID and raw swapchain')
    if app_id <= 0 or app_id > 0xffffffff or frame_id != app_id:
        raise MissingEvidence('missing/zero AppFrameId or FrameId does not equal AppFrameId')
    return pid, swapchain, app_id


def percentile(values, fraction):
    return sorted(values)[max(0, math.ceil(len(values) * fraction) - 1)]


def analyze(metadata, rows, events):
    report = {'status': 'pending', 'reasons': [], 'scope': 'single capture; not full matrix acceptance',
              'synthetic_fixture': bool(metadata.get('synthetic_fixture', False))}
    try:
        if metadata.get('status') != 'captured_unvalidated':
            raise MissingEvidence('collector did not complete successfully')
        if metadata.get('smoke'):
            raise MissingEvidence('smoke captures cannot satisfy acceptance')
        if metadata.get('artifact_errors'):
            raise MissingEvidence('collector artifact copy failed; inspect artifact_errors')
        if metadata.get('collector_exit_code') != 0:
            raise MissingEvidence('collector exit code missing/nonzero')
        if metadata.get('presentmon_version') != '2.6.0' or metadata.get('presentmon_sha256') != 'b2a706bc6ad475749e3b7e3409263aa1e6906d45bdcf993f6dbc0f660188f1af':
            raise MissingEvidence('collector version/hash is not the pinned official executable')
        frequency = integer(metadata.get('qpc_frequency'), 'qpc_frequency')
        pid = integer(metadata.get('test_pid'), 'test_pid')
        if frequency <= 0:
            raise MissingEvidence('QPC frequency must be positive')
        monitor = metadata.get('target_monitor') or {}
        numerator = integer(monitor.get('RefreshNumerator'), 'target refresh numerator')
        denominator = integer(monitor.get('RefreshDenominator'), 'target refresh denominator')
        if numerator <= 0 or denominator <= 0:
            raise MissingEvidence('native target refresh rational is missing')
        started = integer(metadata.get('started_qpc'), 'capture started_qpc')
        finished = integer(metadata.get('finished_qpc'), 'capture finished_qpc')
        if finished <= started:
            raise MissingEvidence('invalid capture QPC interval')
        hz = numerator / denominator
        period = 1000 / hz
        report.update(refresh_hz=hz, period_ms=period, target_monitor=monitor.get('Device'))
        for key in ('Device', 'RefreshNumerator', 'RefreshDenominator', 'Dpi'):
            if (metadata.get('target_monitor_after') or {}).get(key) != monitor.get(key):
                raise MissingEvidence('target monitor/mode/DPI changed or final check missing')
        frames = [e for e in events if e.get('kind') == 'frame']
        inputs = [e for e in events if e.get('kind') == 'input']
        if not frames or not inputs or not rows:
            raise MissingEvidence('empty display/frame/input sample set')
        # PresentId belongs to a VidPnSourceId/LayerIndex tuple; it is not
        # documented as DXGI GetLastPresentCount. Require a verified ETW bridge.
        app_bridge = any(f.get('identity_source') == 'verified_presentmon_app_frame' for f in frames)
        if any(e.get('kind') == 'audit_error' for e in events):
            raise MissingEvidence('native normalization contains audit errors')
        if app_bridge and any(f.get('identity_source') != 'verified_presentmon_app_frame' for f in frames):
            raise MissingEvidence('mixed bridge identity schemas')
        key_for = app_key if app_bridge else display_key
        all_keys = set()
        row_by_key = {}
        displayed = {}
        cpu, gpu = [], []
        dropped = 0
        for row in rows:
            if integer(row.get('ProcessID'), 'CSV ProcessID') != pid:
                raise MissingEvidence('CSV includes a process other than the explicit test PID')
            if app_bridge:
                key = app_key(row, csv_row=True)
                if key in all_keys:
                    raise MissingEvidence('nonunique AppFrameId receipt including undisplayed rows')
                all_keys.add(key)
                row_by_key[key] = row
            if row.get('DisplayedTime') == 'NA':
                dropped += 1
                continue
            duration = number(row.get('DisplayedTime'), 'CSV DisplayedTime')
            latency = number(row.get('DisplayLatency'), 'CSV DisplayLatency')
            if duration < 0 or latency < 0:
                raise MissingEvidence('negative display duration/latency')
            if duration == 0:
                dropped += 1
                continue
            start = integer(row.get('CPUStartQPC'), 'CSV CPUStartQPC')
            key = key_for(row, csv_row=True)
            shown = start + latency * frequency / 1000
            if shown < started - period * frequency / 1000 or shown > finished + period * frequency / 1000:
                raise MissingEvidence('display samples are outside this capture QPC interval')
            if key in displayed:
                raise MissingEvidence('ambiguous reused PresentId; retain a bounded trace or extend identity')
            displayed[key] = shown
            for field, values in (('CPUBusy', cpu), ('GPUBusy', gpu)):
                raw = row.get(field, row.get('Ms' + field))
                if raw not in (None, '', 'NA'):
                    busy = number(raw, field)
                    if busy < 0:
                        raise MissingEvidence(f'negative {field}')
                    values.append(busy)
        if not displayed:
            raise MissingEvidence('no actual displayed frames (Present calls do not count)')
        if not cpu or not gpu:
            raise MissingEvidence('CPU/GPU tail samples missing')
        report.update(displayed_frames=len(displayed), undisplayed_frames=dropped,
                      cpu_busy_p99_ms=percentile(cpu, .99) if cpu else None,
                      cpu_busy_max_ms=max(cpu) if cpu else None,
                      gpu_busy_p99_ms=percentile(gpu, .99) if gpu else None,
                      gpu_busy_max_ms=max(gpu) if gpu else None)
        revisions = {}
        native_frame_keys = set()
        surfaces = set()
        for frame in frames:
            if app_bridge:
                if frame.get('identity_source') != 'verified_presentmon_app_frame':
                    raise MissingEvidence('missing exact AppFrameId bridge')
                if integer(frame.get('hwnd'), 'native HWND') != integer(metadata.get('hwnd'), 'capture HWND'):
                    raise MissingEvidence('native HWND differs from isolated capture target')
                if integer(frame.get('pid'), 'native PID') != pid:
                    raise MissingEvidence('native bridge PID mismatch')
                if integer(frame.get('provider_enabled_keywords'), 'provider keywords') & 0x21 != 0x21:
                    raise MissingEvidence('native marker provider disabled')
                if any(integer(frame.get(k), k) != 0 for k in ('hresult', 'present_start_write_status', 'frame_type_write_status', 'present_end_write_status')):
                    raise MissingEvidence('native Present/marker failure')
                if not frame.get('pane_states_complete') or not frame.get('marker_geometry') or not frame.get('pane_states'):
                    raise MissingEvidence('incomplete exact scene provenance')
                if any(not p.get('geometry') or any(k not in p for k in ('content_signature', 'selection_signature', 'display_offset', 'columns', 'rows')) for p in frame['pane_states']):
                    raise MissingEvidence('incomplete pane geometry/signatures')
                for pane in frame['pane_states']:
                    geometry = pane['geometry']
                    for field in ('x', 'y', 'width', 'height', 'client_width', 'client_height', 'scale_factor'):
                        value = number(geometry.get(field), 'pane ' + field)
                        if field not in ('x', 'y') and value <= 0:
                            raise MissingEvidence('nonpositive pane geometry')
                    if geometry['scale_factor'] * 96 != number(monitor.get('Dpi'), 'target DPI'):
                        raise MissingEvidence('painted pane DPI differs from captured monitor')
                before = integer(frame.get('qpc_before'), 'native QPC before')
                after = integer(frame.get('qpc_after'), 'native QPC after')
                if after < before:
                    raise MissingEvidence('reversed native QPC brackets')
            elif frame.get('identity_source') != 'verified_etw_present_bridge':
                raise MissingEvidence('rendered revision lacks a verified ETW-to-display identity bridge; DXGI count alone is insufficient')
            key = key_for(frame)
            if app_bridge:
                if key in native_frame_keys:
                    raise MissingEvidence('duplicate normalized native AppFrameId')
                native_frame_keys.add(key)
            if app_bridge and key not in row_by_key:
                raise MissingEvidence('native AppFrameId has no collector receipt')
            revision = integer(frame.get('revision'), 'frame revision')
            if revision <= 0 or app_bridge and revision >= 2**24:
                raise MissingEvidence('frame revision must be positive and native scene IDs must fit 24 bits')
            scene_qpc = integer(frame.get('scene_qpc'), 'frame immutable scene QPC')
            if app_bridge and scene_qpc > before:
                raise MissingEvidence('immutable scene was constructed after native Present')
            if scene_qpc < started - period * frequency / 1000 or scene_qpc > finished:
                raise MissingEvidence('scene frame is stale/outside the capture QPC interval')
            if key in displayed:
                if scene_qpc > displayed[key]:
                    raise MissingEvidence('scene constructed after its claimed display time')
                revisions.setdefault(revision, []).append((displayed[key], frame))
                surfaces.add((key[0], key[1], integer(frame.get('hwnd'), 'native HWND')) if app_bridge else key[:3])
        if not revisions:
            raise MissingEvidence('no rendered revisions correlate with actually displayed PresentIds')
        if len(surfaces) != 1:
            raise MissingEvidence('multiple swapchain/display-layer surfaces require separate cadence analysis')
        groups = {}
        queue_delays, dispatch_latencies = {}, {}
        ordered_inputs = []
        visible_updates = []
        seen_ids = set()
        for event in inputs:
            identifier = event.get('input_id')
            if identifier is None or identifier in seen_ids:
                raise MissingEvidence('input IDs missing/duplicated')
            seen_ids.add(identifier)
            interaction = event.get('interaction')
            if interaction not in ('scroll', 'selection', 'resize'):
                raise MissingEvidence('unsupported/missing interaction kind')
            requested = integer(event.get('qpc'), 'input QPC')
            if requested < started or requested > finished:
                raise MissingEvidence('input samples are stale/outside this capture QPC interval')
            revision = integer(event.get('revision'), 'input revision')
            expected, previous = event.get('expected_visible_state'), event.get('previous_visible_state')
            if expected is None or previous is None or expected == previous:
                raise MissingEvidence('input has no distinguishable expected visible change')
            candidates = [(shown, frame) for shown, frame in revisions.get(revision, [])
                          if shown >= requested and frame['scene_qpc'] >= requested
                          and (frame.get('visible_state') or {}).get(interaction) == expected]
            if not candidates:
                raise MissingEvidence(f'input {identifier} has no matching displayed visible revision')
            shown, _ = min(candidates, key=lambda pair: pair[0])
            visible_updates.append(shown)
            if event.get('dispatch_qpc') is not None:
                dispatched = integer(event['dispatch_qpc'], 'input dispatch QPC')
                if not requested <= dispatched <= shown:
                    raise MissingEvidence('input post/dispatch/display chronology invalid')
                queue_delays.setdefault(interaction, []).append((dispatched - requested) * 1000 / frequency)
                dispatch_latencies.setdefault(interaction, []).append((shown - dispatched) * 1000 / frequency)
            groups.setdefault(interaction, []).append((shown - requested) * 1000 / frequency)
            ordered_inputs.append(requested)
        if ordered_inputs != sorted(ordered_inputs):
            raise MissingEvidence('input timestamps are not ordered')
        active_seconds = (max(ordered_inputs) - min(ordered_inputs)) / frequency
        report['active_seconds'] = active_seconds
        if active_seconds < 60 or metadata.get('requested_seconds', 0) < 60:
            raise MissingEvidence('less than 60 seconds of evidenced active interaction')
        # Only intervals covered by actual continuing demands are cadence samples.
        demand_gaps = [(b - a) * 1000 / frequency for a, b in zip(ordered_inputs, ordered_inputs[1:])]
        if not demand_gaps or max(demand_gaps) > 3 * period:
            raise MissingEvidence('activity has long gaps; explicit demand intervals are required to judge cadence')
        # Old pictures or unrelated layers cannot fill gaps in actual visible updates.
        # Matched requests remain pending through their actual display, including
        # the tail after the last input. Do not count idle time after completion.
        times = sorted(set(visible_updates))
        if len(times) < 2:
            raise MissingEvidence('no displayed cadence samples in active interval')
        gaps = [(b - a) * 1000 / frequency for a, b in zip(times, times[1:])]
        missed = sum(max(0, math.floor(gap / period + .5) - 1) for gap in gaps)
        report.update(missed_refreshes=missed, displayed_gap_max_ms=max(gaps),
                      displayed_gap_p99_ms=percentile(gaps, .99),
                      interactions={kind: {'samples': len(values), 'p99_ms': percentile(values, .99),
                                           'max_ms': max(values),
                                           'post_to_dispatch_p99_ms': percentile(queue_delays[kind], .99) if kind in queue_delays else None,
                                           'dispatch_to_display_p99_ms': percentile(dispatch_latencies[kind], .99) if kind in dispatch_latencies else None,
                                           'latency_origin': 'posted_input' if kind in queue_delays else 'input_qpc'} for kind, values in groups.items()})
        failures = []
        if missed:
            failures.append(f'{missed} missed refresh periods during continuous demand (attribution unresolved)')
        for kind, values in groups.items():
            if percentile(values, .99) > 2 * period or max(values) > 3 * period:
                failures.append(f'{kind} exceeds P99 <=2T / max <=3T')
        report['status'] = 'fail' if failures else 'pass'
        report['reasons'] = failures
    except MissingEvidence as error:
        report['reasons'].append(str(error))
    return report


def verified_bytes(directory, filename, metadata, hash_key):
    data = (directory / filename).read_bytes()
    expected_hash = metadata.get(hash_key)
    if not expected_hash or hashlib.sha256(data).hexdigest() != expected_hash:
        raise MissingEvidence(f'{filename} hash missing/mismatched; raw capture provenance is unproven')
    return data


def native_diagnostics(directory, metadata):
    """Inspect archived native/PrintWindow artifacts without promoting them to display proof."""
    diagnostic = {'proves_visible_display': False, 'bridge_status': 'pending'}
    scenes = {}
    if metadata.get('probe_sidecar_sha256'):
        data = verified_bytes(directory, 'probe-events.jsonl', metadata, 'probe_sidecar_sha256')
        events = [json.loads(line) for line in data.decode('utf-8-sig').splitlines() if line.strip()]
        for event in events:
            if event.get('event') == 'metadata':
                if event.get('pid') != metadata.get('test_pid') or event.get('qpc_frequency') != metadata.get('qpc_frequency'):
                    raise MissingEvidence('native sidecar PID/QPC frequency does not match capture')
            if event.get('event') == 'scene_paint':
                revision = integer(event.get('sentinel_revision'), 'native sentinel revision')
                scenes.setdefault(revision, []).append(event)
        diagnostic.update(scene_frames=sum(map(len, scenes.values())),
                          input_posts=sum(e.get('event') == 'input_posted' for e in events),
                          input_receipts=sum(e.get('event') == 'input_received' for e in events),
                          note='CPU scene snapshots and FIFO input receipts require coordinate/content validation and an actual display identity bridge.')
    if metadata.get('probe_summary_sha256'):
        summary = json.loads(verified_bytes(directory, 'probe-summary.json', metadata, 'probe_summary_sha256'))
        if summary.get('pid') != metadata.get('test_pid') or summary.get('qpc_frequency') != metadata.get('qpc_frequency'):
            raise MissingEvidence('native final summary PID/QPC frequency does not match capture')
        diagnostic.update(sidecar_dropped_records=summary.get('sidecar_dropped_records'),
                          unmatched_inputs=max(len(summary.get('unmatched_inputs') or []), summary.get('unmatched_input_count', 0)),
                          summary_status=summary.get('status'),
                          writer_error=summary.get('writer_error'),
                          runtime_error=summary.get('runtime_error'),
                          probe_errors=summary.get('probe_errors'),
                          output_measurement=summary.get('measurement'))
    if metadata.get('sentinel_sha256'):
        data = verified_bytes(directory, 'sentinel.jsonl', metadata, 'sentinel_sha256')
        observations = [json.loads(line) for line in data.decode('utf-8-sig').splitlines() if line.strip()]
        samples = [e['sample'] for e in observations if e.get('event') == 'sentinel_sample']
        valid = [s for s in samples if s.get('bits_valid') and s.get('locator_valid')]
        matched = sum(len(scenes.get(s.get('sentinel_revision'), [])) == 1 for s in valid)
        diagnostic.update(offscreen_samples=len(samples), decoded_sentinel_samples=len(valid),
                          unique_cpu_scene_matches=matched,
                          observer_errors=[e.get('error') for e in observations if e.get('event') == 'sentinel_error'],
                          sentinel_note='PrintWindow is offscreen/possibly newly painted or stale. Matching 24-bit revisions and nearest ETW timestamps cannot establish display timing.')
    return diagnostic


def native_load_reasons(native_metadata, summary):
    """Validate the actual active parser interval, not eventual convergence."""
    reasons = []
    try:
        if len(native_metadata) != 1:
            raise MissingEvidence('native workload metadata missing or ambiguous')
        requested = native_metadata[0]
        continuous = requested.get('continuous')
        if not isinstance(continuous, bool):
            raise MissingEvidence('native workload static/continuous choice missing')
        measure = summary.get('measurement') or {}
        if measure.get('continuous') is not continuous:
            raise MissingEvidence('native workload choice differs from active measurement')
        panes = integer(requested.get('panes'), 'workload pane count')
        if panes <= 0 or measure.get('pane_count') != panes:
            raise MissingEvidence('native active measurement pane count mismatch')
        duration = number(measure.get('actual_duration_seconds'), 'workload active duration')
        frequency = integer(summary.get('qpc_frequency'), 'workload QPC frequency')
        begin = integer(measure.get('start_qpc'), 'workload active start')
        end = integer(measure.get('end_qpc'), 'workload active end')
        if duration <= 0 or frequency <= 0 or end <= begin or abs(duration - (end - begin) / frequency) > 1e-6:
            raise MissingEvidence('native active duration differs from QPC interval')
        if begin != summary.get('measurement_start_qpc'):
            raise MissingEvidence('native workload and interaction intervals differ')
        if measure.get('output_converged') is not True:
            raise MissingEvidence('native output bytes did not converge')
        if continuous:
            counts = measure.get('parsed_interval_bytes_per_pane')
            rates = measure.get('parsed_bytes_per_second_per_pane')
            bursts = measure.get('active_burst_count_per_pane')
            if not all(isinstance(values, list) and len(values) == panes for values in (counts, rates, bursts)):
                raise MissingEvidence('native workload lacks per-pane interval/rate/burst evidence')
            if measure.get('burst_bytes') != 65536:
                raise MissingEvidence('native workload lacks 64KiB bursts')
            for index in range(panes):
                count = integer(counts[index], 'active parsed bytes')
                rate = number(rates[index], 'active parsed rate')
                if count < 0 or abs(rate - count / duration) > 1e-6:
                    raise MissingEvidence('native active rate differs from actual parsed byte count')
                if rate < 1048576:
                    raise MissingEvidence(f'pane {index + 1} active output below required 1MiB/s')
                if integer(bursts[index], 'active burst count') < max(0, int(duration) - 1):
                    raise MissingEvidence(f'pane {index + 1} lacks recurring 64KiB bursts')
        if measure.get('load_valid') is not True:
            raise MissingEvidence('native workload validity not confirmed')
    except (MissingEvidence, TypeError, ValueError, KeyError) as failure:
        reasons.append(str(failure))
    return reasons


def load_capture(directory):
    metadata = json.loads((directory / 'metadata.json').read_text(encoding='utf-8-sig'))
    diagnostic = native_diagnostics(directory, metadata)
    native_reasons = []
    if metadata.get('probe_sidecar_sha256') and not metadata.get('probe_summary_sha256'):
        native_reasons.append('native sidecar lacks a finalized summary; dropped/unmatched records are unknown')
    if metadata.get('probe_summary_sha256'):
        if diagnostic.get('sidecar_dropped_records') != 0:
            native_reasons.append('native summary has dropped/unknown sidecar records')
        if diagnostic.get('unmatched_inputs') or diagnostic.get('runtime_error') or diagnostic.get('probe_errors') or diagnostic.get('writer_error') or diagnostic.get('summary_status') == 'failed':
            native_reasons.append('native summary reports unmatched inputs or probe errors')
    if metadata.get('status') != 'captured_unvalidated':
        report = analyze(metadata, [], [])
        if metadata.get('error'):
            report['reasons'].append(metadata['error'])
        report['native_diagnostics'] = diagnostic
        return report
    csv_path = directory / 'presentmon.csv'
    verified_bytes(directory, 'presentmon.csv', metadata, 'presentmon_csv_sha256')
    sidecar_path = directory / 'revisions.jsonl'
    if not sidecar_path.exists():
        report = analyze(metadata, [], [])
        report['reasons'] = ['No verified rendered-revision/display bridge (revisions.jsonl). Native paint or PrintWindow diagnostics do not prove visible display.']
        report['native_diagnostics'] = diagnostic
        return report
    sidecar = verified_bytes(directory, 'revisions.jsonl', metadata, 'revision_sidecar_sha256')
    with csv_path.open(encoding='utf-8-sig', newline='') as stream:
        rows = list(csv.DictReader(stream))
    events = [json.loads(line) for line in sidecar.decode('utf-8-sig').splitlines() if line.strip()]
    report = analyze(metadata, rows, events)
    if any(e.get('identity_source') == 'verified_presentmon_app_frame' for e in events) and not metadata.get('synthetic_fixture'):
        if not metadata.get('probe_sidecar_sha256') or not metadata.get('probe_summary_sha256'):
            native_reasons.append('AppFrameId bridge requires hashed raw native sidecar and finalized summary')
        else:
            # Recompute the audited bridge from the hashed raw artifacts. A
            # self-declared identity_source string is not verification.
            spec = importlib.util.spec_from_file_location('native_normalization', Path(__file__).with_name('normalize-native.py'))
            normalization = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(normalization)
            native_raw = verified_bytes(directory, 'probe-events.jsonl', metadata, 'probe_sidecar_sha256')
            native_events = [json.loads(line) for line in native_raw.decode('utf-8-sig').splitlines() if line.strip()]
            summary = json.loads(verified_bytes(directory, 'probe-summary.json', metadata, 'probe_summary_sha256'))
            native_reasons.extend(native_load_reasons([e for e in native_events if e.get('event') == 'metadata'], summary))
            recomputed = normalization.normalize(metadata, rows, native_events, summary)
            if recomputed != events:
                native_reasons.append('normalized bridge differs from replay of hashed raw native artifacts')
    report['native_diagnostics'] = diagnostic
    if native_reasons:
        report['status'] = 'pending'
        report['reasons'].extend(native_reasons)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('capture_directory', type=Path)
    parser.add_argument('--output', type=Path, help='Optional new JSON report; raw evidence is never modified')
    args = parser.parse_args()
    try:
        report = load_capture(args.capture_directory)
    except (OSError, ValueError, KeyError, TypeError, AttributeError, IndexError) as error:
        report = {'status': 'pending', 'reasons': [str(error)]}
    text = json.dumps(report, indent=2, ensure_ascii=False)
    if args.output:
        with args.output.open('x', encoding='utf-8') as stream:
            stream.write(text + '\n')
    print(text)
    return {'pass': 0, 'fail': 1, 'pending': 2}[report['status']]


if __name__ == '__main__':
    raise SystemExit(main())
