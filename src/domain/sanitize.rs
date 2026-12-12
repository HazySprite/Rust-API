//! Zero-Copy Input Normalization & Sanitization ด้วย `Cow<'_, str>` (rust-advance Ch.07).
//!
//! Fast path (ข้อมูลสะอาดอยู่แล้ว) -> คืน `Cow::Borrowed(input)` = **0 heap allocation!**
//! Slow path (ต้อง trim / lowercase / escape) -> ค่อย allocate `Cow::Owned(String)`

use std::borrow::Cow;

use crate::error::{AppError, AppResult};

/// Normalize email เป็น lowercase + trim โดยไม่ allocate ถ้าสะอาดอยู่แล้ว
pub fn normalize_email(raw: &str) -> AppResult<Cow<'_, str>> {
    let trimmed = raw.trim();
    if trimmed.len() < 5 || !trimmed.contains('@') {
        return Err(AppError::validation("invalid email format"));
    }
    let Some((local, domain)) = trimmed.split_once('@') else {
        return Err(AppError::validation("invalid email format"));
    };
    if local.is_empty() || domain.len() < 3 || !domain.contains('.') || domain.contains('@') {
        return Err(AppError::validation("invalid email format"));
    }

    let needs_lowercase = trimmed.bytes().any(|b| b.is_ascii_uppercase());
    if needs_lowercase {
        Ok(Cow::Owned(trimmed.to_ascii_lowercase()))
    } else {
        Ok(Cow::Borrowed(trimmed))
    }
}

/// สร้าง URL-safe slug จากชื่อสินค้า (รองรับทั้ง ASCII และ fallback สำหรับภาษาไทย)
pub fn slugify(input: &str) -> Cow<'_, str> {
    let trimmed = input.trim();
    let already_clean = !trimmed.is_empty()
        && !trimmed.starts_with('-')
        && !trimmed.ends_with('-')
        && !trimmed.contains("--")
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');

    if already_clean {
        return Cow::Borrowed(trimmed);
    }

    let mut out = String::with_capacity(trimmed.len());
    let mut last_dash = true;
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    Cow::Owned(out)
}

/// ทำความสะอาด plain text (escape `<` `>` เพื่อป้องกัน XSS เมื่อนำไปแสดงต่อ) แบบ 0-alloc เมื่อไม่มีอักขระพิเศษ
pub fn sanitize_plain_text(input: &str) -> Cow<'_, str> {
    let trimmed = input.trim();
    let needs_escape = trimmed.bytes().any(|b| matches!(b, b'<' | b'>' | b'\0'));
    if !needs_escape {
        return Cow::Borrowed(trimmed);
    }

    let mut out = String::with_capacity(trimmed.len() + 8);
    for ch in trimmed.chars() {
        match ch {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\0' => {}
            _ => out.push(ch),
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_email_zero_copy_fast_path() {
        let clean = normalize_email("alice@example.com").unwrap();
        assert!(matches!(clean, Cow::Borrowed("alice@example.com")));

        let dirty = normalize_email("  Alice@Example.COM ").unwrap();
        assert!(matches!(dirty, Cow::Owned(_)));
        assert_eq!(dirty, "alice@example.com");

        assert!(normalize_email("not-an-email").is_err());
        assert!(normalize_email("a@b@c.com").is_err());
    }

    #[test]
    fn test_slugify_and_sanitize_cow() {
        assert!(matches!(slugify("rust-book-2024"), Cow::Borrowed(_)));
        assert_eq!(slugify("  Mechanical Keyboard Pro! "), "mechanical-keyboard-pro");

        assert!(matches!(sanitize_plain_text("สวัสดีครับ"), Cow::Borrowed(_)));
        assert_eq!(sanitize_plain_text("<script>hi</script>"), "&lt;script&gt;hi&lt;/script&gt;");
    }
}
