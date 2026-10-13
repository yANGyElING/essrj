"""Normalize exact native Scene/AppFrameId evidence. Audit failures remain in output."""
import argparse
import csv
import importlib.util
import json
from decimal import Decimal, InvalidOperation
from pathlib import Path

spec = importlib.util.spec_from_file_location('analysis', Path(__file__).with_name('analyze-presentmon.py'))
a = importlib.util.module_from_spec(spec)
spec.loader.exec_module(a)


def visible(scene):
    panes = scene.get('pane_states')
    if not scene.get('pane_states_complete') or not panes:
        raise a.MissingEvidence('incomplete pane state')
    ids = [p.get('pane_id') for p in panes]
    if None in ids or len(set(ids)) != len(ids):
        raise a.MissingEvidence('missing/duplicate pane IDs')
    ordered = sorted(panes, key=lambda p: p['pane_id'])
    for p in ordered:
        geometry = p.get('geometry') or {}
        for k in ('x', 'y', 'width', 'height', 'client_width', 'client_height', 'scale_factor'):
            n = a.number(geometry.get(k), 'pane geometry ' + k)
            if k not in ('x', 'y') and n <= 0:
                raise a.MissingEvidence('nonpositive pane geometry')
        if geometry['scale_factor'] != scene.get('scale_factor'):
            raise a.MissingEvidence('pane DPI differs from exact scene')
        for k in ('content_signature', 'selection_signature', 'display_offset', 'columns', 'rows'):
            a.integer(p.get(k), k)
    # These state tuples describe painted content, not input sequence allocations.
    def signature(fields):
        return json.dumps([[p['pane_id']] + [p[k] for k in fields] for p in ordered], sort_keys=True, separators=(',', ':'))
    return {'scroll': signature(('display_offset', 'content_signature', 'geometry')),
            'selection': signature(('selection_signature', 'geometry')),
            'resize': signature(('columns', 'rows', 'geometry'))}


def validate_input_transport(metadata, events, receipts):
    """Prove native entry -> GPUI receipt, without FIFO/time heuristics."""
    if metadata.get('input_transport') != 'registered-native-id':
        return []
    errors = []
    begins, ends, posts = {}, {}, {}
    for e in events:
        kind = e.get('event')
        table = {'native_input_begin': begins, 'native_input_end': ends, 'input_posted': posts}.get(kind)
        if table is not None:
            seq = e.get('seq')
            if not isinstance(seq, int) or isinstance(seq, bool) or seq <= 0 or seq in table:
                errors.append('invalid/duplicate native input identity')
            else:
                table[seq] = e
    expected_messages = {'move': 0x200, 'down': 0x201, 'up': 0x202, 'wheel': 0x20a}
    for receipt in receipts:
        seq, action = receipt.get('seq'), receipt.get('action')
        if seq is None or action == 'resize':
            continue
        begin, end, post = begins.get(seq), ends.get(seq), posts.get(seq)
        detail = (post or {}).get('detail') or {}
        if not begin or not end or not post:
            errors.append('GPUI receipt lacks registered native begin/end/post')
            continue
        coordinates = [detail.get('x_physical'), detail.get('y_physical'), detail.get('wparam')]
        if any(not isinstance(n, int) or isinstance(n, bool) for n in coordinates) or action not in expected_messages:
            errors.append('native input payload missing/invalid')
            continue
        raw_position = (coordinates[0] & 0xffff) | ((coordinates[1] & 0xffff) << 16)
        if (receipt.get('native_input_seq') != seq or end.get('delivered') is not True
            or begin.get('pid') != metadata.get('pid') or end.get('pid') != metadata.get('pid')
            or begin.get('hwnd') != end.get('hwnd') or begin.get('hwnd') != detail.get('hwnd')
            or begin.get('message') != expected_messages.get(action) or begin.get('message') != detail.get('message')
            or begin.get('wparam') != detail.get('wparam') or begin.get('lparam') != raw_position
            or not begin.get('qpc', -1) <= receipt.get('qpc', -2) <= end.get('qpc', -3)):
            errors.append('native input identity/payload/scope/dispatch ordering mismatch')
    return errors


def normalize(metadata, rows, events, summary):
    output = []
    def error(reason, **detail):
        output.append(dict(kind='audit_error', reason=reason, **detail))
    pid = metadata.get('test_pid')
    if summary.get('pid') != pid or summary.get('qpc_frequency') != metadata.get('qpc_frequency'):
        error('final summary PID/QPC mismatch')
    if summary.get('sidecar_dropped_records') != 0 or summary.get('runtime_error') or summary.get('probe_errors') or summary.get('writer_error') or summary.get('status') == 'failed':
        error('native summary invalid or incomplete')
    if summary.get('unmatched_input_count') or summary.get('unmatched_inputs'):
        error('native posts/receipts remain unmatched')
    csv_keys = {}
    for row in rows:
        try:
            key = a.app_key(row, True)
            if key[0] != pid or key in csv_keys:
                raise a.MissingEvidence('CSV unrelated PID or duplicate AppFrameId')
            csv_keys[key] = row
        except a.MissingEvidence as failure:
            error(str(failure))
    native_metadata = [e for e in events if e.get('event') == 'metadata']
    if len(native_metadata) != 1 or native_metadata[0].get('pid') != pid or native_metadata[0].get('qpc_frequency') != metadata.get('qpc_frequency'):
        error('native metadata PID/QPC missing or mismatched')
    expected_panes = native_metadata[0].get('panes') if len(native_metadata) == 1 else None
    if not isinstance(expected_panes, int) or expected_panes <= 0:
        error('native expected pane count missing/invalid')
    viewport_targets = {}
    scenes, binds, presents, receipts, posts = {}, {}, [], [], {}
    for e in events:
        kind = e.get('event')
        if kind == 'scene_paint':
            identifier = e.get('frame_id')
            if identifier in scenes or not isinstance(identifier, int) or not 0 < identifier < 2**24 or identifier != e.get('sentinel_revision'):
                error('duplicate/wrapped/invalid scene ID', scene_id=identifier)
            else:
                scenes[identifier] = e
        elif kind == 'viewport_target':
            anchor = e.get('top_row_anchor')
            if not isinstance(anchor, list) or len(anchor) != 3 or any(not isinstance(n, int) or isinstance(n, bool) for n in anchor):
                error('viewport intent lacks a stable generation/screen/row anchor', native=e)
            else:
                viewport_targets.setdefault(e.get('seq'), []).append(e)
        elif kind == 'native_bind':
            binds.setdefault((e.get('scene_id'), e.get('hwnd')), []).append(e)
        elif kind == 'native_present':
            presents.append(e)
        elif kind == 'input_received':
            receipts.append(e)
        elif kind == 'input_posted':
            if e.get('seq') in posts:
                error('duplicate input post', seq=e.get('seq'))
            posts[e.get('seq')] = e
        elif kind == 'input_unmatched' or str(kind).endswith('_error'):
            error('native unmatched/error record', native=e)
    for failure in validate_input_transport(native_metadata[0] if len(native_metadata) == 1 else {}, events, receipts):
        error(failure)
    surfaces, seen = set(), set()
    valid_scenes = {}
    first_display = {}
    for p in presents:
        try:
            key = a.app_key(dict(p, frame_id=p.get('app_frame_id')))
            if key in seen or key[0] != pid or p.get('hwnd') != metadata.get('hwnd'):
                raise a.MissingEvidence('duplicate/native unrelated AppFrameId or HWND')
            seen.add(key)
            if key not in csv_keys:
                begin, end = metadata.get('started_qpc'), metadata.get('finished_qpc')
                if isinstance(begin, int) and isinstance(end, int) and isinstance(p.get('qpc_before'), int) and (p['qpc_before'] < begin or p['qpc_before'] > end):
                    output.append(dict(kind='native_outside_capture', native_present=p))
                    continue
                raise a.MissingEvidence('native marker lacks exact CSV AppFrameId receipt')
            if p.get('hresult') != 0 or any(p.get(k) != 0 for k in ('present_start_write_status', 'frame_type_write_status', 'present_end_write_status')) or a.integer(p.get('provider_enabled_keywords'), 'provider keywords') & 0x21 != 0x21:
                raise a.MissingEvidence('native Present/marker failed or disabled')
            scene = scenes.get(p.get('scene_id'))
            provenance = binds.get((p.get('scene_id'), p.get('hwnd')), [])
            if not scene or not provenance or any(b.get('scene') != scene or not b.get('marker_geometry') for b in provenance):
                raise a.MissingEvidence('missing/mismatched exact scene binding')
            state = visible(scene)
            if len(scene['pane_states']) != expected_panes:
                raise a.MissingEvidence('pane count mismatch')
            if not scene['qpc'] <= p['qpc_before'] <= p['qpc_after']:
                raise a.MissingEvidence('native QPC ordering invalid')
            surfaces.add((key[0], key[1], p.get('hwnd')))
            row = csv_keys[key]
            output.append(dict(p, kind='frame', identity_source='verified_presentmon_app_frame', revision=scene['frame_id'],
                               frame_id=p['app_frame_id'], scene_qpc=scene['qpc'], visible_state=state,
                               pane_states_complete=True, pane_states=scene['pane_states'], marker_geometry=provenance[0]['marker_geometry'],
                               raw_display_identity={k: row.get(k) for k in ('PresentId', 'VidPnSourceId', 'LayerIndex', 'PresentMode')},
                               latest_receipt_seq=scene.get('latest_receipt_seq')))
            valid_scenes[scene['frame_id']] = (scene, state)
            if row.get('DisplayedTime') not in (None, '', 'NA', '0'):
                if a.number(row.get('DisplayedTime'), 'DisplayedTime') > 0:
                    latency = a.number(row.get('DisplayLatency'), 'DisplayLatency')
                    if latency < 0:
                        raise a.MissingEvidence('negative DisplayLatency')
                    shown = Decimal(a.integer(row.get('CPUStartQPC'), 'CPUStartQPC')) + Decimal(row['DisplayLatency']) * Decimal(metadata['qpc_frequency']) / 1000
                    first_display[scene['frame_id']] = min(first_display.get(scene['frame_id'], shown), shown)
        except (a.MissingEvidence, KeyError, TypeError) as failure:
            error(str(failure), native_present=p)
    if len(surfaces) != 1:
        error('requires one isolated PID/HWND/swapchain')
    for key in csv_keys.keys() - seen:
        error('CSV AppFrameId lacks native Present', app_frame_id=key[2])
    receipts.sort(key=lambda e: e.get('qpc', 0))
    states = sorted(valid_scenes.values(), key=lambda pair: pair[0]['qpc'])
    received_sequences = set()
    for index, receipt in enumerate(receipts):
        seq, action = receipt.get('seq'), receipt.get('action')
        begin, end_capture = metadata.get('started_qpc'), metadata.get('finished_qpc')
        if isinstance(begin, int) and isinstance(end_capture, int) and isinstance(receipt.get('qpc'), int) and not begin <= receipt['qpc'] <= end_capture:
            output.append(dict(kind='input_outside_capture', receipt=receipt, post=posts.get(seq)))
            if seq is not None:
                received_sequences.add(seq)
            continue
        if seq is None or seq in received_sequences or seq not in posts or receipt.get('matching_candidates') != 1:
            error('input receipt lacks unique matched post', receipt=receipt)
            continue
        received_sequences.add(seq)
        if action in ('down', 'up') or action == 'move' and not receipt.get('detail', {}).get('dragging'):
            output.append(dict(kind='control', input_id=seq, qpc=receipt['qpc'], action=action, receipt=receipt))
            continue
        gesture = (receipt.get('posted_detail') or posts[seq].get('detail') or {}).get('gesture')
        interaction = {'wheel': 'scroll', 'move': 'scroll' if gesture == 'scrollbar' else 'selection', 'resize': 'resize'}.get(action)
        if not interaction:
            error('unknown input action', receipt=receipt)
            continue
        end = receipts[index + 1]['qpc'] if index + 1 < len(receipts) else float('inf')
        before = [pair for pair in states if pair[0]['qpc'] < receipt['qpc'] and first_display.get(pair[0]['frame_id'], Decimal('Infinity')) <= receipt['qpc']]
        before.sort(key=lambda pair: first_display[pair[0]['frame_id']])
        applicable = [pair for pair in states if receipt['qpc'] <= pair[0]['qpc'] < end and pair[0].get('latest_receipt_seq') == seq]
        if not before or not applicable:
            error('no exact painted state in receipt applicability interval', receipt=receipt)
            continue
        previous_scene = before[-1][0]
        def relevant(s):
            panes = sorted(s['pane_states'], key=lambda p: p['pane_id'])
            fields = {'scroll': ('display_offset',), 'selection': ('selection_signature',), 'resize': ('columns', 'rows', 'geometry')}[interaction]
            return [[p[k] for k in fields] for p in panes]
        previous = before[-1][1][interaction]
        def scroll_target_matches(s):
            old_panes = {pane['pane_id']: pane for pane in previous_scene['pane_states']}
            for intent in viewport_targets.get(seq, []):
                if not receipt['qpc'] <= intent.get('qpc', 0) <= s['qpc']:
                    continue
                pane = next((pane for pane in s['pane_states'] if pane['pane_id'] == intent.get('pane_id')), None)
                old = old_panes.get(intent.get('pane_id'))
                if pane and old and pane.get('top_row_anchor') == intent['top_row_anchor'] and pane.get('top_row_anchor') != old.get('top_row_anchor'):
                    return True
            return False
        changed = [pair for pair in applicable if pair[1][interaction] != previous and
                   (scroll_target_matches(pair[0]) if interaction == 'scroll' else relevant(pair[0]) != relevant(previous_scene)) and
                   pair[0]['frame_id'] in first_display]
        if not changed:
            error('no displayed scene proves this input applied to its actual target', receipt=receipt)
            continue
        scene, state = min(changed, key=lambda pair: first_display[pair[0]['frame_id']])
        output.append(dict(kind='input', input_id=seq, interaction=interaction, qpc=posts[seq]['qpc'],
                           dispatch_qpc=receipt['qpc'], revision=scene['frame_id'],
                           previous_visible_state=previous, expected_visible_state=state[interaction],
                           applicable_until_qpc=None if end == float('inf') else end, receipt=receipt, post=posts[seq]))
    for seq in posts.keys() - received_sequences:
        error('posted input never uniquely dispatched (possibly coalesced)', post=posts[seq])
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('metadata', type=Path)
    parser.add_argument('csv', type=Path)
    parser.add_argument('probe_events', type=Path)
    parser.add_argument('probe_summary', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    load = lambda path: json.loads(path.read_text(encoding='utf-8-sig'))
    try:
        with args.csv.open(encoding='utf-8-sig', newline='') as stream:
            rows = list(csv.DictReader(stream))
        events = [json.loads(line) for line in args.probe_events.read_text(encoding='utf-8-sig').splitlines() if line.strip()]
        result = normalize(load(args.metadata), rows, events, load(args.probe_summary))
    except (OSError, ValueError, TypeError, KeyError, AttributeError, InvalidOperation) as failure:
        result = [dict(kind='audit_error', reason=str(failure))]
    with args.output.open('x', encoding='utf-8') as stream:
        for event in result:
            stream.write(json.dumps(event, ensure_ascii=False) + '\n')
    return 2 if any(e['kind'] == 'audit_error' for e in result) else 0


if __name__ == '__main__':
    raise SystemExit(main())
