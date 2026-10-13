"""Audit official same-swapchain DXGI statistics; diagnostic only, never ETW PresentId.
GetFrameStatistics supplies a display timestamp only when PresentRefreshCount
and SyncRefreshCount are equal. Other samples remain unknown; no refresh-rate
interpolation. CPU Present brackets are ordering checks only. Unobserved presentations never receive timestamps.
"""
import argparse
import importlib.util
import json
import math
from collections import Counter
from decimal import Decimal
from pathlib import Path

spec = importlib.util.spec_from_file_location('native', Path(__file__).with_name('normalize-native.py'))
native = importlib.util.module_from_spec(spec)
spec.loader.exec_module(native)
FIELDS = ('last_present_count', 'displayed_present_count', 'present_refresh_count',
          'sync_refresh_count', 'sync_qpc_time', 'count_status', 'statistics_status')
SOURCE = 'same IDXGISwapChain GetLastPresentCount/GetFrameStatistics pair; never kernel ETW PresentId'


def normalize(metadata, events, summary):
    output, errors, flags = [], [], []
    def error(reason, **details):
        errors.append(dict(kind='audit_error', reason=reason, **details))
    def flag(reason, **details):
        flags.append(dict(kind='diagnostic_flag', reason=reason, **details))
    def positive(value, label):
        value = native.a.integer(value, label)
        if value <= 0:
            raise native.a.MissingEvidence('nonpositive ' + label)
        return value
    def identity(e):
        return (positive(e.get('pid'), 'PID'), native.a.address(e.get('swapchain')),
                positive(e.get('hwnd'), 'HWND'))
    try:
        pid = positive(metadata.get('test_pid'), 'test PID')
        hwnd = positive(metadata.get('hwnd'), 'test HWND')
        freq = positive(metadata.get('qpc_frequency'), 'QPC frequency')
        monitor = metadata.get('target_monitor') or {}
        numerator = positive(monitor.get('RefreshNumerator'), 'refresh numerator')
        denominator = positive(monitor.get('RefreshDenominator'), 'refresh denominator')
        period_ticks = Decimal(freq) * denominator / numerator
        period_ms = Decimal(1000) * denominator / numerator
        measurement = summary.get('measurement') or {}
        begin = positive(measurement.get('start_qpc'), 'measurement start')
        end = positive(measurement.get('end_qpc'), 'measurement end')
        if end <= begin:
            raise native.a.MissingEvidence('reversed measurement interval')
    except (native.a.MissingEvidence, TypeError) as failure:
        return [dict(kind='audit_error', reason=str(failure))], dict(status='missing_evidence', acceptance=False)
    if summary.get('pid') != pid or summary.get('qpc_frequency') != freq:
        error('final summary PID/QPC mismatch')
    if summary.get('sidecar_dropped_records') != 0 or summary.get('runtime_error') or summary.get('probe_errors') or summary.get('writer_error') or summary.get('status') == 'failed':
        error('native summary invalid or incomplete')
    if summary.get('unmatched_input_count') or summary.get('unmatched_inputs'):
        error('native posts/receipts remain unmatched')
    after = metadata.get('target_monitor_after') or {}
    if any(after.get(k) != monitor.get(k) for k in ('Device','RefreshNumerator','RefreshDenominator','Dpi')) or metadata.get('monitor_transition_detected'):
        error('monitor/mode/DPI changed or final observation missing')
    if metadata.get('monitor_read_error') or metadata.get('target_window_retired_qpc'):
        error('physical monitor observation incomplete')
    if monitor.get('Foreground') is not True or monitor.get('Visible') is not True or monitor.get('Minimized') is not False:
        error('initial isolated window is not visible foreground')
    native_meta = [e for e in events if e.get('event') == 'metadata']
    if len(native_meta) != 1 or native_meta[0].get('pid') != pid or native_meta[0].get('qpc_frequency') != freq:
        error('native metadata PID/QPC missing or mismatched')
    panes = native_meta[0].get('panes') if len(native_meta) == 1 else None
    scenes, binds, stats, presents, posts, receipts, targets = {}, {}, {}, [], {}, [], {}
    surfaces = set()
    for e in events:
        kind = e.get('event')
        if kind == 'scene_paint':
            scene_id = e.get('frame_id')
            if not isinstance(scene_id, int) or isinstance(scene_id, bool) or not 0 < scene_id < 2**24 or scene_id != e.get('sentinel_revision') or scene_id in scenes:
                error('duplicate/wrapped/invalid scene ID', scene_id=scene_id)
            else:
                scenes[scene_id] = e
        elif kind == 'native_bind':
            binds.setdefault((e.get('scene_id'), e.get('hwnd')), []).append(e)
        elif kind == 'dxgi_statistics':
            key = (e.get('pid'), e.get('hwnd'), e.get('swapchain'), e.get('submission_app_frame_id'))
            if key in stats:
                error('duplicate DXGI submission identity', identity=key)
            else:
                stats[key] = e
        elif kind == 'native_present':
            presents.append(e)
        elif kind == 'input_posted':
            if e.get('seq') in posts:
                error('duplicate input post', seq=e.get('seq'))
            posts[e.get('seq')] = e
        elif kind == 'input_received':
            receipts.append(e)
        elif kind == 'viewport_target':
            targets.setdefault(e.get('seq'), []).append(e)
        elif kind == 'input_unmatched' or str(kind).endswith('_error'):
            error('native unmatched/error record', native=e)
    if len(native_meta) == 1:
        for failure in native.validate_input_transport(native_meta[0], events, receipts):
            error(failure)
    # SwapchainLocal last-present count maps only to the native record carrying it.
    # AppFrameId is merely the key of the same call pair, never a DXGI count.
    local, app_ids, observations, used_stats = {}, set(), [], set()
    previous_count = None
    for p in presents:
        try:
            surface = identity(p)
            if surface[0] != pid or surface[2] != hwnd or surface[1] <= 0:
                raise native.a.MissingEvidence('native PID/HWND/swapchain mismatch')
            surfaces.add(surface)
            app_id = positive(p.get('app_frame_id'), 'AppFrameId')
            if app_id in app_ids:
                raise native.a.MissingEvidence('duplicate native AppFrameId')
            app_ids.add(app_id)
            if p.get('hresult') != 0:
                raise native.a.MissingEvidence('native Present failed')
            key = (pid, hwnd, p.get('swapchain'), app_id)
            s = stats.get(key)
            embedded = all(k in p for k in FIELDS)
            if s:
                used_stats.add(key)
                if s.get('source') != SOURCE or identity(s) != surface:
                    raise native.a.MissingEvidence('DXGI statistics source/identity mismatch')
                if embedded and any(p[k] != s.get(k) for k in FIELDS):
                    raise native.a.MissingEvidence('embedded/split DXGI statistics differ')
            elif embedded and p.get('statistics_source') == SOURCE:
                s = p
            else:
                raise native.a.MissingEvidence('missing exact DXGI call-pair record')
            before, after_qpc = positive(p.get('qpc_before'), 'Present before'), positive(p.get('qpc_after'), 'Present after')
            if before > after_qpc:
                raise native.a.MissingEvidence('reversed native Present brackets')
            if s.get('count_status') != 0:
                raise native.a.MissingEvidence('GetLastPresentCount failed; resource epoch unknown')
            count = positive(s.get('last_present_count'), 'local last present count')
            if count in local or previous_count is not None and count <= previous_count:
                raise native.a.MissingEvidence('local present counter reset/duplicate; resource epoch unknown')
            previous_count = count
            local[count] = p
            observations.append((p, s))
        except (native.a.MissingEvidence, KeyError, TypeError) as failure:
            error(str(failure), native_present=p)
    if len(surfaces) != 1:
        error('requires one isolated PID/HWND/swapchain resource epoch')
    for key in stats.keys() - used_stats:
        error('DXGI statistics lack exact native submission', identity=key)
    displayed, observed_counts = {}, {}
    last_display_count, last_refresh, last_sync = None, None, None
    for submission, s in observations:
        try:
            sample_qpc = positive(s.get('qpc'), 'statistics sample QPC')
            if s.get('statistics_status') != 0:
                if begin <= sample_qpc <= end:
                    raise native.a.MissingEvidence('GetFrameStatistics failed/disjoint in measurement; resource epoch unknown')
                flag('statistics unavailable outside measurement', status=s.get('statistics_status'), qpc=sample_qpc)
                continue
            count = positive(s.get('displayed_present_count'), 'displayed local present count')
            refresh = positive(s.get('present_refresh_count'), 'present refresh count')
            sync_refresh = positive(s.get('sync_refresh_count'), 'sync refresh count')
            sync_qpc = positive(s.get('sync_qpc_time'), 'SyncQPCTime')
            if refresh != sync_refresh:
                flag('display timestamp unknown: refresh counters differ', statistics=s)
                continue
            signature = (refresh, sync_refresh, sync_qpc)
            if count in observed_counts:
                # Later synchronization samples may differ while anchoring the same display.
                calculated = Decimal(sync_qpc)
                if abs(calculated - observed_counts[count]) > 1:
                    raise native.a.MissingEvidence('repeated display count has inconsistent display timestamp')
                continue
            if last_display_count is not None and (count < last_display_count or refresh <= last_refresh or sync_qpc < last_sync):
                raise native.a.MissingEvidence('display/refresh/QPC counter reset; resource epoch unknown')
            if last_display_count is not None and count > last_display_count + 1:
                flag('skipped local present counts have unknown display status', first=last_display_count+1, last=count-1)
            last_display_count, last_refresh, last_sync = count, refresh, sync_qpc
            shown = Decimal(sync_qpc)
            observed_counts[count] = shown
            p = local.get(count)
            if p is None:
                raise native.a.MissingEvidence('display count lacks actual native local-count mapping')
            if count > s['last_present_count'] or shown < p['qpc_before'] or shown > sample_qpc:
                raise native.a.MissingEvidence('DXGI display timestamp/count ordering invalid')
            scene = scenes.get(p.get('scene_id'))
            binding = binds.get((p.get('scene_id'), hwnd), [])
            if not scene or not binding or any(b.get('scene') != scene or not b.get('marker_geometry') for b in binding):
                raise native.a.MissingEvidence('missing/mismatched immutable scene binding')
            state = native.visible(scene)
            if len(scene['pane_states']) != panes or not scene['qpc'] <= p['qpc_before'] <= p['qpc_after']:
                raise native.a.MissingEvidence('pane count/scene chronology invalid')
            if scene.get('scale_factor') != monitor.get('Dpi', 0) / 96:
                raise native.a.MissingEvidence('exact scene DPI differs from physical monitor')
            frame = dict(kind='frame', identity_source='official_same_swapchain_dxgi_statistics',
                         resource_epoch=0, pid=pid, hwnd=hwnd, swapchain=p['swapchain'],
                         app_frame_id=p['app_frame_id'], swapchain_local_present_count=count,
                         revision=scene['frame_id'], scene_qpc=scene['qpc'],
                         displayed_qpc=str(shown), display_statistics=s,
                         native_present=p, scene=scene, visible_state=state)
            displayed.setdefault(scene['frame_id'], []).append(frame)
            output.append(frame)
        except (native.a.MissingEvidence, KeyError, TypeError) as failure:
            error(str(failure), statistics=s)
    receipts.sort(key=lambda e: e.get('qpc', 0))
    seen_receipts, valid_latencies, valid_post_latencies, display_updates = set(), [], [], []
    baseline_missing, target_missing = 0, 0
    active_posts = {seq for seq,p in posts.items() if begin <= p.get('qpc', 0) <= end}
    measured_receipts = 0
    frames = [f for fs in displayed.values() for f in fs]
    for index, receipt in enumerate(receipts):
        if not begin <= receipt.get('qpc', 0) <= end:
            continue
        seq = receipt.get('seq')
        try:
            if seq is None or seq in seen_receipts or seq not in posts or receipt.get('matching_candidates') != 1:
                raise native.a.MissingEvidence('input receipt lacks unique posted identity')
            seen_receipts.add(seq)
            post = posts[seq]
            if post.get('action') != receipt.get('action') or post.get('detail') != receipt.get('posted_detail') or post.get('qpc', end+1) > receipt['qpc']:
                raise native.a.MissingEvidence('input post/receipt exact details or chronology differ')
            action = receipt.get('action')
            if action in ('down', 'up') or action == 'move' and not receipt.get('detail', {}).get('dragging'):
                output.append(dict(kind='control', input_id=seq, receipt=receipt, post=post))
                continue
            measured_receipts += 1
            gesture = (post.get('detail') or {}).get('gesture')
            interaction = {'wheel':'scroll','move':'scroll' if gesture == 'scrollbar' else 'selection','resize':'resize'}.get(action)
            if interaction is None:
                raise native.a.MissingEvidence('unknown input action')
            until = receipts[index+1]['qpc'] if index+1 < len(receipts) else end
            # Baseline is the last ACTUALLY displayed state at receipt, not the last paint.
            baseline = [f for f in frames if Decimal(f['displayed_qpc']) <= receipt['qpc'] and f['scene_qpc'] < receipt['qpc']]
            if not baseline:
                baseline_missing += 1
                raise native.a.MissingEvidence('input has no actual displayed baseline')
            old = max(baseline, key=lambda f: Decimal(f['displayed_qpc']))
            candidates = [f for f in frames if receipt['qpc'] <= f['scene_qpc'] < until and f['scene'].get('latest_receipt_seq') == seq and receipt['qpc'] <= Decimal(f['displayed_qpc']) <= end]
            def matches(f):
                if f['visible_state'][interaction] == old['visible_state'][interaction]:
                    return False
                new_panes = {p['pane_id']:p for p in f['scene']['pane_states']}
                old_panes = {p['pane_id']:p for p in old['scene']['pane_states']}
                if interaction == 'scroll':
                    for target in targets.get(seq, []):
                        anchor = target.get('top_row_anchor')
                        pane_id = target.get('pane_id')
                        if isinstance(anchor, list) and len(anchor) == 3 and all(isinstance(n,int) and not isinstance(n,bool) for n in anchor) and receipt['qpc'] <= target.get('qpc',0) <= f['scene_qpc'] and pane_id in new_panes and pane_id in old_panes:
                            if new_panes[pane_id].get('top_row_anchor') == anchor and old_panes[pane_id].get('top_row_anchor') != anchor:
                                return True
                    return False
                fields = ('selection_signature',) if interaction == 'selection' else ('columns','rows','geometry')
                return any(any(p[k] != old_panes[id][k] for k in fields) for id,p in new_panes.items())
            candidates = [f for f in candidates if matches(f)]
            if not candidates:
                target_missing += 1
                raise native.a.MissingEvidence('input has no exact displayed changed target in applicability interval')
            f = min(candidates, key=lambda f: Decimal(f['displayed_qpc']))
            shown = Decimal(f['displayed_qpc'])
            latency = float((shown - receipt['qpc']) * 1000 / freq)
            posted_latency = float((shown - post['qpc']) * 1000 / freq)
            valid_latencies.append(latency)
            valid_post_latencies.append(posted_latency)
            display_updates.append(shown)
            output.append(dict(kind='input', input_id=seq, interaction=interaction, displayed_qpc=str(shown),
                               receipt_latency_ms=latency, post_latency_ms=posted_latency,
                               revision=f['revision'], baseline_revision=old['revision'],
                               previous_visible_state=old['visible_state'][interaction],
                               expected_visible_state=f['visible_state'][interaction], receipt=receipt, post=post))
        except (native.a.MissingEvidence, KeyError, TypeError) as failure:
            error(str(failure), receipt=receipt)
    for seq in active_posts - seen_receipts:
        error('active input post lacks unique receipt', post=posts[seq])
    active_frames = sorted((f for f in frames if begin <= Decimal(f['displayed_qpc']) <= end), key=lambda f: Decimal(f['displayed_qpc']))
    gaps = [float((Decimal(b['displayed_qpc'])-Decimal(a['displayed_qpc']))*1000/freq) for a,b in zip(active_frames,active_frames[1:])]
    # Sparse observed presents do not prove that intervening refreshes were
    # missed. Preserve the observed gaps and leave missed refreshes unknown.
    missed = None
    refresh_counts = [f['display_statistics']['present_refresh_count'] for f in active_frames]
    refresh_misses = sum(max(0,b-a-1) for a,b in zip(refresh_counts,refresh_counts[1:]))
    def tails(values):
        return dict(samples=len(values), p99_ms=native.a.percentile(values,.99) if values else None, max_ms=max(values) if values else None)
    duration = (end-begin)/freq
    report = dict(status='diagnostic_valid' if not errors else 'missing_evidence', acceptance=False,
                  scope='official DXGI same-swapchain diagnostic; no CPU/GPU busy metrics or full PRD acceptance',
                  measurement_seconds=duration, at_least_60_seconds=duration>=60,
                  period_ms=float(period_ms), p99_limit_ms=float(2*period_ms), max_limit_ms=float(3*period_ms),
                  active_posts=len(active_posts), measured_receipts=measured_receipts,
                  valid_inputs=len(valid_latencies), missing_displayed_baselines=baseline_missing,
                  missing_displayed_targets=target_missing, displayed_frames=len(active_frames),
                  receipt_latency=tails(valid_latencies), post_latency=tails(valid_post_latencies),
                  displayed_gaps=tails(gaps), display_missed_refreshes=missed,
                  observed_refresh_counter_misses=None,
                  observed_refresh_counter_gaps=refresh_misses,
                  display_miss_limit=0, unknown_local_present_counts=sum(f['last']-f['first']+1 for f in flags if 'first' in f),
                  error_count=len(errors), flag_counts=dict(Counter(f['reason'] for f in flags)))
    report['valid_input_thresholds_met'] = bool(valid_latencies) and report['post_latency']['p99_ms'] <= float(2*period_ms) and max(valid_post_latencies) <= float(3*period_ms)
    # Coverage is mandatory; diagnostics with missing posts/targets never become passes.
    if duration < 60:
        flag('measurement shorter than 60 seconds')
    output.extend(flags)
    output.extend(errors)
    return output, report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('metadata', type=Path)
    parser.add_argument('probe_events', type=Path)
    parser.add_argument('probe_summary', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--report', type=Path, required=True)
    args = parser.parse_args()
    load = lambda path: json.loads(path.read_text(encoding='utf-8-sig'))
    try:
        events = [json.loads(line) for line in args.probe_events.read_text(encoding='utf-8-sig').splitlines() if line.strip()]
        rows, report = normalize(load(args.metadata), events, load(args.probe_summary))
    except (OSError, ValueError, TypeError, KeyError) as failure:
        rows, report = [dict(kind='audit_error', reason=str(failure))], dict(status='missing_evidence', acceptance=False)
    with args.output.open('x', encoding='utf-8') as stream:
        for row in rows:
            stream.write(json.dumps(row, ensure_ascii=False)+'\n')
    with args.report.open('x', encoding='utf-8') as stream:
        json.dump(report, stream, indent=2)
    return 0 if report['status'] == 'diagnostic_valid' else 2


if __name__ == '__main__':
    raise SystemExit(main())
