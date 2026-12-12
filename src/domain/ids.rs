//! Strongly-Typed Domain IDs generated via Declarative Macro (rust-101 Ch.23, 29 + rust-advance Ch.07, 08, 19).
//!
//! - ป้องกันการสลับ `OrderId` กับ `BookingId` หรือ `UserId` ตั้งแต่ตอน compile (Newtype Pattern)
//! - `#[repr(transparent)]`: memory layout เหมือน `String` เป๊ะ (0 bytes overhead!)
//! - `impl Borrow<str>`: ค้นหาใน `HashMap<OrderId, V>` ด้วย `&str` ได้โดย 0 heap allocation!
//! - ใช้ `UUIDv7` (`Uuid::now_v7()`) เพื่อเรียงลำดับตามเวลาได้ดีใน database B-Tree index

use std::borrow::Borrow;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

macro_rules! define_id {
    (
        $(#[$meta:meta])*
        $name:ident, prefix = $prefix:literal
    ) => {
        $(#[$meta])*
        #[repr(transparent)]
        #[derive(
            Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, ToSchema,
        )]
        #[serde(transparent)]
        #[schema(value_type = String)]
        pub struct $name(String);

        impl $name {
            pub const PREFIX: &'static str = $prefix;

            /// สร้าง ID ใหม่แบบ time-ordered `UUIDv7` พร้อม prefix เช่น `ord_019...`
            pub fn new() -> Self {
                Self(format!("{}_{}", Self::PREFIX, Uuid::now_v7()))
            }

            /// สร้างจาก string ที่มีอยู่แล้ว (เช่นจาก database หรือ path param)
            pub fn parse_raw(raw: impl Into<String>) -> Self {
                Self(raw.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }

            pub fn into_inner(self) -> String {
                self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl FromStr for $name {
            type Err = std::convert::Infallible;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Ok(Self(s.to_owned()))
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_owned())
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        // Borrow<str> มีสัญญาว่า Hash/Eq/Ord เหมือน str ทุกประการ -> Zero-allocation HashMap lookup!
        impl Borrow<str> for $name {
            fn borrow(&self) -> &str {
                &self.0
            }
        }
    };
}

define_id!(
    /// รหัสผู้ใช้งาน (prefix: `usr_`)
    UserId,
    prefix = "usr"
);

define_id!(
    /// รหัสสินค้า E-Commerce (prefix: `prd_`)
    ProductId,
    prefix = "prd"
);

define_id!(
    /// รหัสคำสั่งซื้อ E-Commerce (prefix: `ord_`)
    OrderId,
    prefix = "ord"
);

define_id!(
    /// รหัสรายการสินค้าในคำสั่งซื้อ (prefix: `ori_`)
    OrderItemId,
    prefix = "ori"
);

define_id!(
    /// รหัสทรัพยากรที่เปิดให้จอง เช่น ห้องประชุม/สนาม/คลาส (prefix: `res_`)
    ResourceId,
    prefix = "res"
);

define_id!(
    /// รหัสการจอง (prefix: `bkg_`)
    BookingId,
    prefix = "bkg"
);

define_id!(
    /// รหัสรายการชำระเงิน (prefix: `pay_`)
    PaymentId,
    prefix = "pay"
);

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::mem::size_of;

    #[test]
    fn test_newtype_ids_are_zero_overhead_and_borrow_lookup() {
        assert_eq!(size_of::<OrderId>(), size_of::<String>());
        let id = OrderId::new();
        assert!(id.as_str().starts_with("ord_"));

        let mut map: HashMap<OrderId, &str> = HashMap::new();
        let raw = id.as_str().to_owned();
        map.insert(id, "active");

        // Zero-allocation lookup ด้วย &str ผ่าน Borrow<str>
        assert_eq!(map.get(raw.as_str()), Some(&"active"));
    }
}
