//! Fitting a picture inside a recipe's two side limits.

/// The largest size inside max_width by max_height with the proportions of width by height,
/// never larger than width by height, each side at least 1. Whole numbers only, rounded down.
pub fn fit(width: u32, height: u32, max_width: u32, max_height: u32) -> (u32, u32) {
    let (w, h) = (u64::from(width.max(1)), u64::from(height.max(1)));
    let (max_w, max_h) = (u64::from(max_width.max(1)), u64::from(max_height.max(1)));
    if w <= max_w && h <= max_h {
        return (w as u32, h as u32);
    }
    // The side that reaches its limit first decides: max_w / w <= max_h / h.
    let (w, h) = if max_w * h <= max_h * w {
        (max_w, h * max_w / w)
    } else {
        (w * max_h / h, max_h)
    };
    (w.max(1) as u32, h.max(1) as u32)
}
