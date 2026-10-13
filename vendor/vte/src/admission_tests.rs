//! Regression tests for tty7's opt-in admission/replay API.
use crate::ansi::{Handler, Processor};
use crate::{OscClass, OscLimits};

#[derive(Default)]
struct Effects {
    text: String,
    bells: usize,
    titles: Vec<Option<String>>,
    clipboard: Vec<Vec<u8>>,
    rejected: Vec<(OscClass, usize)>,
}
impl Handler for Effects {
    fn input(&mut self, c: char) { self.text.push(c); }
    fn bell(&mut self) { self.bells += 1; }
    fn set_title(&mut self, title: Option<String>) { self.titles.push(title); }
    fn clipboard_store(&mut self, _: u8, bytes: &[u8]) { self.clipboard.push(bytes.to_vec()); }
    fn control_rejected(&mut self, class: OscClass, limit: usize) { self.rejected.push((class, limit)); }
}

#[test]
fn osc_boundary_is_whole_message_and_failed_title_has_no_partial_effect() {
    for terminator in [b"\x07".as_slice(), b"\x1b\\".as_slice()] {
        let limit = 32;
        for delta in [-1i32, 0, 1] {
            let mut parser: Processor = Processor::new();
            parser.set_osc_limits(OscLimits { general: limit, clipboard: 128 });
            let mut effects = Effects::default();
            let length = (limit as i32 + delta) as usize;
            let text = "t".repeat(length - 4 - terminator.len());
            let mut packet = b"\x1b]0;".to_vec();
            packet.extend_from_slice(text.as_bytes());
            packet.extend_from_slice(terminator);
            packet.extend_from_slice(b"after");
            for chunk in packet.chunks(3) { parser.advance(&mut effects, chunk); }
            assert_eq!(effects.text, "after");
            if delta <= 0 {
                assert_eq!(effects.titles, vec![Some(text)]);
                assert!(effects.rejected.is_empty());
            } else {
                assert!(effects.titles.is_empty());
                assert_eq!(effects.rejected, vec![(OscClass::General, limit)]);
            }
        }
    }
}

#[test]
fn unfinished_oversize_osc_does_not_keep_accumulating_and_cancel_recovers() {
    let mut parser: Processor = Processor::new();
    parser.set_osc_limits(OscLimits { general: 32, clipboard: 128 });
    let mut effects = Effects::default();
    parser.advance(&mut effects, b"\x1b]0;");
    for _ in 0..1000 { parser.advance(&mut effects, b"unended-payload"); }
    assert_eq!(effects.rejected.len(), 1);
    assert!(effects.titles.is_empty());
    parser.advance(&mut effects, b"\x18visible\x1b]0;valid\x07");
    assert_eq!(effects.text, "visible");
    assert_eq!(effects.titles, vec![Some("valid".into())]);
}

#[test]
fn only_clipboard_command_gets_the_larger_budget() {
    for (command, accepted) in [("52;c;", true), ("520;c;", false), ("0;", false)] {
        let mut parser: Processor = Processor::new();
        parser.set_osc_limits(OscLimits { general: 16, clipboard: 128 });
        let mut effects = Effects::default();
        let bytes = format!("\x1b]{command}{}\x07tail", "A".repeat(64));
        for chunk in bytes.as_bytes().chunks(7) { parser.advance(&mut effects, chunk); }
        assert_eq!(effects.text, "tail");
        assert_eq!(effects.rejected.is_empty(), accepted);
        if accepted { assert_eq!(effects.clipboard.len(), 1); }
    }
}

#[test]
fn sync_replay_yields_preserving_all_bells_and_following_bytes() {
    let mut parser: Processor = Processor::new();
    let mut effects = Effects::default();
    let mut packet = b"\x1b[?2026h".to_vec();
    packet.extend(std::iter::repeat(7).take(65536));
    packet.extend_from_slice(b"\x1b[?2026lafter");
    let mut consumed = 0;
    let mut yielded = 0;
    while consumed < packet.len() || parser.replay_pending() {
        let before = effects.bells;
        let chunk = &packet[consumed..packet.len().min(consumed + 1024)];
        let done = parser.advance_bounded(&mut effects, chunk, 1024);
        consumed += done;
        if done == 0 { yielded += 1; }
        assert!(effects.bells - before <= 32, "cached replay bypassed the event quantum");
        assert!(yielded < 10000, "bounded replay stopped making progress");
    }
    assert!(yielded > 100);
    assert_eq!(effects.bells, 65536);
    assert_eq!(effects.text, "after");
}

#[test]
fn sync_timeout_replay_yields_and_retains_the_same_effects_as_original_processor() {
    let packet = b"\x1b[?2026hhello\x07world";
    let mut original: Processor = Processor::new();
    let mut reference = Effects::default();
    original.advance(&mut reference, packet);
    original.stop_sync(&mut reference);
    let mut bounded: Processor = Processor::new();
    let mut actual = Effects::default();
    let mut consumed = 0;
    while consumed < packet.len() {
        consumed += bounded.advance_bounded(&mut actual, &packet[consumed..], 8);
    }
    bounded.stop_sync(&mut actual);
    while bounded.replay_pending() { bounded.advance_bounded(&mut actual, &[], 4); }
    assert_eq!(actual.text, reference.text);
    assert_eq!(actual.bells, reference.bells);
}
