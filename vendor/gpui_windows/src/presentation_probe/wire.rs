use std::sync::atomic::{AtomicU32, Ordering};

pub(super) fn allocate_id(last: &AtomicU32) -> Option<u32> {
    last.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
        value.checked_add(1)
    })
    .ok()
    .map(|previous| previous + 1)
}

pub(super) fn frame_type_payload(id: u32) -> [u8; 9] {
    let mut bytes = [0; 9];
    bytes[..4].copy_from_slice(&id.to_le_bytes());
    bytes[4] = 1; // Intel_PresentMon::FrameType::Original
    bytes[5..].copy_from_slice(&id.to_le_bytes());
    bytes
}

pub(super) fn enabled_keywords(level: u8, any: u64, all: u64) -> u64 {
    if level != 0 && level < 4 {
        return 0;
    }
    [1u64, 0x20]
        .into_iter()
        .filter(|keyword| keyword & any != 0 && keyword & all == all)
        .fold(0, |bits, keyword| bits | keyword)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn official_packed_v1_payload() {
        assert_eq!(
            frame_type_payload(0x12345678),
            [0x78, 0x56, 0x34, 0x12, 1, 0x78, 0x56, 0x34, 0x12]
        );
    }
    #[test]
    fn distinct_nonzero_ids_and_no_wrap() {
        let counter = AtomicU32::new(0);
        assert_eq!(allocate_id(&counter), Some(1));
        assert_eq!(allocate_id(&counter), Some(2));
        counter.store(u32::MAX - 1, Ordering::Relaxed);
        assert_eq!(allocate_id(&counter), Some(u32::MAX));
        assert_eq!(allocate_id(&counter), None);
        assert_eq!(allocate_id(&counter), None);
        assert_eq!(counter.load(Ordering::Relaxed), u32::MAX);
    }
    #[test]
    fn matches_official_level_any_and_all_filtering() {
        assert_eq!(enabled_keywords(0, 0x21, 0), 0x21);
        assert_eq!(enabled_keywords(4, 1, 0), 1);
        assert_eq!(enabled_keywords(3, 0x21, 0), 0);
        assert_eq!(enabled_keywords(4, 0, 0), 0);
        assert_eq!(enabled_keywords(4, 0x21, 0x20), 0x20);
        assert_eq!(enabled_keywords(4, 0x21, 0x21), 0);
    }
}
