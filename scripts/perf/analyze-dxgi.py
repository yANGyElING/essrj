"""Diagnostic exact DXGI frame statistics -> native scene latency.

This uses swap-chain-local PresentCount, NEVER an ETW/kernel PresentId.
Only equal PresentRefreshCount/SyncRefreshCount yields a timestamp: no
refresh-rate interpolation, nearest-time join, or invented dropped frames.
Missing observations and failed/short captures remain explicit. This tool
cannot by itself certify all refresh deadlines or total R6 coverage.
"""
import argparse
import importlib.util
import json
import math
from pathlib import Path

_spec = importlib.util.spec_from_file_location("native_normalizer", Path(__file__).with_name("normalize-native.py"))
_native = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_native)


def analyze(events, summary):
    errors, observations, unresolved = [], [], []
    metadata = [e for e in events if e.get("event") == "metadata"]
    if len(metadata) != 1:
        return {"valid_capture": False, "errors": ["requires one native metadata record"], "r6_pass": False}
    meta = metadata[0]
    pid, frequency = meta.get("pid"), meta.get("qpc_frequency")
    if not isinstance(frequency, int) or frequency <= 0 or pid != summary.get("pid") or frequency != summary.get("qpc_frequency"):
        return {"valid_capture": False, "errors": ["PID/QPC metadata mismatch"], "r6_pass": False}
    if summary.get("status") != "captured_unvalidated" or any(summary.get(k) for k in ("runtime_error", "probe_errors", "writer_error", "sidecar_dropped_records", "unmatched_input_count", "unmatched_inputs")):
        errors.append("capture failed, sidecar lost records, or inputs unmatched; diagnostic samples are not acceptance")
    measurement = summary.get("measurement", {})
    if measurement.get("load_valid") is not True or measurement.get("output_converged") is not True:
        errors.append("output load/convergence not validated")
    if measurement.get("actual_duration_seconds", 0) < 60:
        errors.append("activity shorter than 60 seconds")
    statistics_by_submission = {}
    for e in events:
        if e.get("event") == "dxgi_statistics":
            key = (e.get("pid"), e.get("hwnd"), e.get("swapchain"), e.get("submission_app_frame_id"))
            if key in statistics_by_submission:
                errors.append("duplicate submission statistics")
            statistics_by_submission[key] = e
    scenes, binds, presents, stats = {}, {}, {}, []
    receipts, posts, targets = [], {}, {}
    for e in events:
        kind = e.get("event")
        if kind == "scene_paint":
            ident = e.get("frame_id")
            if not isinstance(ident, int) or not 0 < ident < 2**24 or ident != e.get("sentinel_revision") or ident in scenes:
                errors.append("invalid/duplicate/wrapped scene ID")
            else:
                scenes[ident] = e
        elif kind == "native_bind":
            binds.setdefault((e.get("scene_id"), e.get("hwnd")), []).append(e)
        elif kind == "native_present":
            submission_key = (e.get("pid"), e.get("hwnd"), e.get("swapchain"), e.get("app_frame_id"))
            counters = statistics_by_submission.get(submission_key, {})
            key = submission_key[:3] + (counters.get("last_present_count"),)
            if counters.get("tid") != e.get("tid") or not e.get("qpc_after", 0) <= counters.get("qpc", -1) <= e.get("qpc", -1):
                errors.append("submission statistics lack exact same-callback identity/order")
                continue
            if e.get("hresult") != 0 or counters.get("count_status") != 0 or key[0] != pid or not isinstance(key[3], int) or key[3] <= 0 or key in presents:
                errors.append("failed/unrelated/ambiguous submission count")
            else:
                presents[key] = e
        elif kind == "dxgi_statistics":
            stats.append(e)
        elif kind == "input_posted":
            if e.get("seq") in posts:
                errors.append("duplicate posted input")
            posts[e.get("seq")] = e
        elif kind == "input_received" and e.get("seq") is not None:
            receipts.append(e)
        elif kind == "viewport_target":
            targets.setdefault(e.get("seq"), []).append(e)
    errors.extend(_native.validate_input_transport(meta, events, receipts))
    surfaces = {key[:3] for key in presents}
    if len(surfaces) != 1:
        errors.append("requires a single native PID/HWND/swapchain epoch")
    observed = {}
    last_count = last_refresh = last_time = 0
    for sample in stats:
        # Initial DXGI_ERROR_FRAME_STATISTICS_DISJOINT and zero counters are
        # unobserved startup, not evidence that a particular frame displayed.
        if sample.get("statistics_status") != 0 or sample.get("sync_qpc_time", 0) <= 0:
            unresolved.append({"kind": "statistics_unavailable", "sample": sample})
            continue
        count = sample.get("displayed_present_count")
        refresh = sample.get("present_refresh_count")
        shown = sample.get("sync_qpc_time")
        key = (sample.get("pid"), sample.get("hwnd"), sample.get("swapchain"), count)
        present = presents.get(key)
        if not present or sample.get("count_status") != 0 or count > sample.get("last_present_count", -1):
            errors.append("display counter has no exact successful native submission")
            continue
        if sample.get("sync_refresh_count") != refresh:
            unresolved.append({"kind": "timestamp_requires_interpolation", "sample": sample})
            continue
        if count < last_count or refresh < last_refresh or shown < last_time:
            errors.append("display statistics counter reset or timestamp regression")
            continue
        last_count, last_refresh, last_time = count, refresh, shown
        scene = scenes.get(present.get("scene_id"))
        provenance = binds.get((present.get("scene_id"), present.get("hwnd")), [])
        if not scene or not provenance or any(b.get("scene") != scene or not b.get("marker_geometry") for b in provenance):
            errors.append("display lacks exact immutable scene binding")
            continue
        try:
            _native.visible(scene)
        except (_native.a.MissingEvidence, KeyError, TypeError) as failure:
            errors.append(str(failure))
            continue
        if len(scene.get("pane_states", [])) != meta.get("panes") or not scene["qpc"] <= present["qpc_before"] <= present["qpc_after"] <= shown <= sample["qpc"]:
            errors.append("scene/submission/display/query ordering or pane count invalid")
            continue
        if key in observed:
            if observed[key]["display_qpc"] != shown or observed[key]["refresh_count"] != refresh:
                errors.append("same displayed present has conflicting refresh/timestamp")
            continue
        observation = {"identity_source": "same_swapchain_dxgi_frame_statistics", "swapchain_present_count": count,
                       "app_frame_id": present["app_frame_id"], "scene_id": scene["frame_id"], "display_qpc": shown,
                       "refresh_count": refresh, "scene": scene, "native_present": present, "statistics": sample}
        observed[key] = observation
        observations.append(observation)
    observations.sort(key=lambda item: item["display_qpc"])
    seen_seq, samples, missing, controls = set(), [], [], []
    receipts.sort(key=lambda item: item["qpc"])
    begin, finish = measurement.get("start_qpc", 0), measurement.get("end_qpc", 0)
    for index, receipt in enumerate(receipts):
        seq = receipt["seq"]
        if seq in seen_seq or seq not in posts or receipt.get("matching_candidates") != 1:
            errors.append("input receipt lacks one exact posted message")
            continue
        seen_seq.add(seq)
        if not begin <= receipt["qpc"] <= finish:
            continue
        posted_qpc = posts[seq].get("qpc")
        if not isinstance(posted_qpc, int) or isinstance(posted_qpc, bool) or not 0 <= posted_qpc <= receipt["qpc"]:
            errors.append("input post/dispatch chronology invalid")
            continue
        action = receipt["action"]
        if action in ("down", "up") or action == "move" and not receipt.get("detail", {}).get("dragging"):
            controls.append(seq)
            continue
        gesture = (receipt.get("posted_detail") or posts[seq].get("detail") or {}).get("gesture")
        interaction = {"wheel": "scroll", "resize": "resize", "move": "scroll" if gesture == "scrollbar" else "selection"}.get(action)
        if interaction is None:
            errors.append("unknown input interaction")
            continue
        before = [o for o in observations if o["display_qpc"] <= receipt["qpc"] and o["scene"]["qpc"] < receipt["qpc"]]
        end = receipts[index + 1]["qpc"] if index + 1 < len(receipts) else finish
        applicable = [o for o in observations if receipt["qpc"] <= o["scene"]["qpc"] < end and o["scene"].get("latest_receipt_seq") == seq]
        if not before:
            missing.append({"seq": seq, "interaction": interaction, "reason": "no observed pre-input display"})
            continue
        previous = {p["pane_id"]: p for p in before[-1]["scene"]["pane_states"]}
        def applied(o):
            scene = o["scene"]
            for p in scene["pane_states"]:
                old = previous.get(p["pane_id"])
                if not old:
                    return False
                if interaction == "scroll":
                    for target in targets.get(seq, []):
                        anchor = target.get("top_row_anchor")
                        if isinstance(anchor, list) and len(anchor) == 3 and target.get("pane_id") == p["pane_id"] and receipt["qpc"] <= target["qpc"] <= scene["qpc"] and p.get("top_row_anchor") == anchor and anchor != old.get("top_row_anchor"):
                            return True
                elif interaction == "selection" and p["selection_signature"] != old["selection_signature"]:
                    return True
                elif interaction == "resize" and any(p[k] != old[k] for k in ("columns", "rows", "geometry")):
                    return True
            return False
        changed = [o for o in applicable if applied(o)]
        if not changed:
            missing.append({"seq": seq, "interaction": interaction, "reason": "no exact observed displayed input target"})
            continue
        first = min(changed, key=lambda o: o["display_qpc"])
        samples.append({"seq": seq, "interaction": interaction, "receipt_qpc": receipt["qpc"],
                        "posted_qpc": posted_qpc, "display_qpc": first["display_qpc"], "scene_id": first["scene_id"],
                        "app_frame_id": first["app_frame_id"], "latency_ms": (first["display_qpc"] - posted_qpc) * 1000 / frequency,
                        "post_to_dispatch_ms": (receipt["qpc"] - posted_qpc) * 1000 / frequency,
                        "dispatch_to_display_ms": (first["display_qpc"] - receipt["qpc"]) * 1000 / frequency,
                        "dispatch_to_scene_ms": (first["scene"]["qpc"] - receipt["qpc"]) * 1000 / frequency,
                        "scene_to_display_ms": (first["display_qpc"] - first["scene"]["qpc"]) * 1000 / frequency})
    for seq in posts.keys() - seen_seq:
        errors.append(f"posted input {seq} not uniquely dispatched")
    metrics = {}
    for interaction in ("scroll", "selection", "resize"):
        subset = [s for s in samples if s["interaction"] == interaction]
        if not subset:
            continue
        def distribution(field):
            xs = sorted(s[field] for s in subset)
            return {"p99_ms": xs[max(0, math.ceil(len(xs) * .99) - 1)], "max_ms": xs[-1]}
        metrics[interaction] = {"samples": len(subset), "input_to_display": distribution("latency_ms"),
                                "post_to_dispatch": distribution("post_to_dispatch_ms"),
                                "dispatch_to_display": distribution("dispatch_to_display_ms"),
                                "dispatch_to_scene": distribution("dispatch_to_scene_ms"), "scene_to_display": distribution("scene_to_display_ms")}
    unobserved = [p["app_frame_id"] for key, p in presents.items() if key not in observed]
    return {"schema": 1, "source": "official same-swapchain DXGI_FRAME_STATISTICS; equal refresh counters only",
            "pid": pid, "metadata": meta, "valid_capture": not errors and not missing,
            "errors": errors, "unresolved_statistics": len(unresolved), "observed_displayed_presents": len(observations),
            "submitted_presents": len(presents), "unobserved_submissions": unobserved,
            "missing_inputs": missing, "metrics": metrics, "input_samples": samples,
            "display_observations": [{k: v for k, v in o.items() if k not in ("scene", "native_present", "statistics")} for o in observations],
            "r6_pass": False, "limitations": ["Unobserved submissions are unknown, not classified as dropped.",
              "DXGI timestamp is the OS-reported vsync, not an optical panel-response measurement.",
              "Refresh deadline attribution, final source, complete matrix and endurance remain required."]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("probe_directory", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    events = [json.loads(line) for line in (args.probe_directory / "probe-events.jsonl").read_text(encoding="utf-8-sig").splitlines() if line.strip()]
    summary = json.loads((args.probe_directory / "probe-summary.json").read_text(encoding="utf-8-sig"))
    result = analyze(events, summary)
    with args.output.open("x", encoding="utf-8") as stream:
        json.dump(result, stream, indent=2, ensure_ascii=False)
    print(json.dumps({k: result[k] for k in ("valid_capture", "observed_displayed_presents", "unresolved_statistics", "metrics")}, indent=2))
    print("missing inputs:", len(result["missing_inputs"]), "errors:", len(result["errors"]))
    return 0 if result["valid_capture"] else 2


if __name__ == "__main__":
    raise SystemExit(main())
