//! Images that are too small or too low-resolution are not sent to OCR.
//! The reason is stored with the page so the user can see why it was skipped.

pub const MIN_SHORT_SIDE: u32 = 48;
pub const MIN_LONG_SIDE: u32 = 160;

pub fn skip_reason(width: u32, height: u32) -> Option<String> {
    if width == 0 || height == 0 {
        return Some("画像のサイズを読めなかったため読み飛ばしました。".into());
    }
    let short = width.min(height);
    let long = width.max(height);
    if short < MIN_SHORT_SIDE {
        return Some(format!(
            "画像が小さすぎるため読み飛ばしました（短辺 {short} px。{MIN_SHORT_SIDE} px 以上が必要です）。"
        ));
    }
    if long < MIN_LONG_SIDE {
        return Some(format!(
            "解像度が低すぎるため読み飛ばしました（長辺 {long} px。{MIN_LONG_SIDE} px 以上が必要です）。"
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiny_and_low_resolution_images_record_a_reason() {
        let small = skip_reason(20, 80).unwrap();
        assert!(small.contains("小さすぎ"), "{small}");
        assert!(small.contains("20"), "{small}");
        let low = skip_reason(100, 120).unwrap();
        assert!(low.contains("解像度が低すぎ"), "{low}");
        assert!(low.contains("120"), "{low}");
        assert!(skip_reason(200, 300).is_none());
        assert!(skip_reason(0, 400).unwrap().contains("サイズ"));
    }
}
