//! Compile-Time Safe Money & Sealed Currency Trait (rust-advance Ch.02, 03, 08).
//!
//! - ห้ามใช้ `f64` เก็บเงินเด็ดขาด! เก็บเป็นจำนวนเต็มหน่วยย่อย (`i64` minor units เช่น สตางค์ / cents)
//! - ใช้ **Sealed Trait** (`Currency: private::Sealed`) เพื่อจำกัดสกุลเงินที่รองรับอย่างปลอดภัย
//! - ใช้ **`PhantomData<C>`** + **`#[repr(transparent)]`** ให้ `Money<Thb>` กับ `Money<Usd>`
//!   บวกข้ามสกุลกันไม่ได้ตั้งแต่ตอน compile โดยมีขนาดเพียง 8 bytes เท่ากับ `i64` ล้วน!

use std::fmt;
use std::marker::PhantomData;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::error::{AppError, AppResult};

mod private {
    pub trait Sealed {}
    impl Sealed for super::Thb {}
    impl Sealed for super::Usd {}
}

/// Sealed trait สำหรับสกุลเงินระดับ Type System
pub trait Currency: private::Sealed + Copy + Default + fmt::Debug + 'static {
    const CODE: &'static str;
    const SYMBOL: &'static str;
    const MINOR_UNIT_DIVISOR: i64 = 100;
}

/// เงินบาทไทย (1 THB = 100 สตางค์)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Thb;

impl Currency for Thb {
    const CODE: &'static str = "THB";
    const SYMBOL: &'static str = "฿";
}

/// เงินดอลลาร์สหรัฐ (1 USD = 100 cents)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Usd;

impl Currency for Usd {
    const CODE: &'static str = "USD";
    const SYMBOL: &'static str = "$";
}

/// จำนวนเงินแบบ Compile-Time Currency Safe (ขนาด 8 bytes = 0 bytes overhead!)
///
/// # ตัวอย่างการใช้งาน
///
/// ```
/// use rust_api::domain::money::{Money, Thb};
///
/// let a = Money::<Thb>::from_minor(10_000).unwrap(); // 100.00 THB
/// let b = Money::<Thb>::from_minor(5_050).unwrap();  //  50.50 THB
/// let total = a.checked_add(b).unwrap();
/// assert_eq!(total.minor(), 15_050);
/// assert_eq!(total.to_string(), "150.50 THB");
/// ```
///
/// # ป้องกันการบวกข้ามสกุลเงินตั้งแต่ตอน compile (`compile_fail` doctest)
///
/// ```compile_fail
/// use rust_api::domain::money::{Money, Thb, Usd};
///
/// let thb = Money::<Thb>::from_minor(10_000).unwrap();
/// let usd = Money::<Usd>::from_minor(1_000).unwrap();
/// // ต้อง compile ไม่ผ่าน! ห้ามบวก THB กับ USD โดยตรง!
/// let _ = thb.checked_add(usd);
/// ```
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Money<C: Currency> {
    minor: i64,
    _currency: PhantomData<C>,
}

impl<C: Currency> Money<C> {
    pub const ZERO: Self = Self {
        minor: 0,
        _currency: PhantomData,
    };

    /// สร้างยอดเงินจากหน่วยย่อย (เช่น สตางค์) โดยห้ามติดลบ
    pub fn from_minor(minor: i64) -> AppResult<Self> {
        if minor < 0 {
            return Err(AppError::validation(format!(
                "money amount cannot be negative: {minor}"
            )));
        }
        Ok(Self {
            minor,
            _currency: PhantomData,
        })
    }

    pub const fn minor(self) -> i64 {
        self.minor
    }

    pub fn checked_add(self, rhs: Self) -> AppResult<Self> {
        self.minor
            .checked_add(rhs.minor)
            .ok_or_else(|| AppError::validation("money addition overflow"))
            .map(|minor| Self {
                minor,
                _currency: PhantomData,
            })
    }

    pub fn checked_sub(self, rhs: Self) -> AppResult<Self> {
        let diff = self
            .minor
            .checked_sub(rhs.minor)
            .ok_or_else(|| AppError::validation("money subtraction underflow"))?;
        Self::from_minor(diff)
    }

    pub fn checked_mul_qty(self, qty: u32) -> AppResult<Self> {
        self.minor
            .checked_mul(i64::from(qty))
            .ok_or_else(|| AppError::validation("money multiplication overflow"))
            .map(|minor| Self {
                minor,
                _currency: PhantomData,
            })
    }

    /// คำนวณค่าธรรมเนียมจาก Basis Points (1 bps = 0.01%, เช่น 275 bps = 2.75%) แบบปัดขึ้นอย่างปลอดภัย
    pub fn fee_bps(self, bps: u32) -> AppResult<Self> {
        let wide = i128::from(self.minor)
            .checked_mul(i128::from(bps))
            .ok_or_else(|| AppError::validation("fee calculation overflow"))?;
        let fee = (wide + 9_999) / 10_000;
        let minor = i64::try_from(fee)
            .map_err(|_| AppError::validation("fee exceeds i64 range"))?;
        Self::from_minor(minor)
    }
}

impl<C: Currency> fmt::Display for Money<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let major = self.minor / C::MINOR_UNIT_DIVISOR;
        let frac = self.minor % C::MINOR_UNIT_DIVISOR;
        write!(f, "{major}.{frac:02} {}", C::CODE)
    }
}

/// Runtime Currency Enum สำหรับ API Payload และ Database Persistence
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "UPPERCASE")]
pub enum CurrencyCode {
    #[default]
    Thb,
    Usd,
}

impl CurrencyCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Thb => Thb::CODE,
            Self::Usd => Usd::CODE,
        }
    }

    /// คำนวณค่าธรรมเนียมด้วย integer arithmetic ผ่าน typed `Money<C>`
    pub fn compute_fee_minor(self, amount_minor: i64, bps: u32) -> AppResult<i64> {
        match self {
            Self::Thb => Ok(Money::<Thb>::from_minor(amount_minor)?.fee_bps(bps)?.minor()),
            Self::Usd => Ok(Money::<Usd>::from_minor(amount_minor)?.fee_bps(bps)?.minor()),
        }
    }
}

impl fmt::Display for CurrencyCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CurrencyCode {
    type Err = AppError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_uppercase().as_str() {
            "THB" => Ok(Self::Thb),
            "USD" => Ok(Self::Usd),
            other => Err(AppError::validation(format!(
                "unsupported currency '{other}' (supported: THB, USD)"
            ))),
        }
    }
}

/// Helper คำนวณยอดรวมแบบ integer minor units ที่ตรวจ overflow ทุกจุด
pub fn checked_line_total(unit_price_minor: i64, qty: u32, currency: CurrencyCode) -> AppResult<i64> {
    if qty == 0 {
        return Err(AppError::validation("quantity must be at least 1"));
    }
    match currency {
        CurrencyCode::Thb => Ok(Money::<Thb>::from_minor(unit_price_minor)?
            .checked_mul_qty(qty)?
            .minor()),
        CurrencyCode::Usd => Ok(Money::<Usd>::from_minor(unit_price_minor)?
            .checked_mul_qty(qty)?
            .minor()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    #[test]
    fn test_money_zero_size_overhead_and_arithmetic() {
        assert_eq!(size_of::<Money<Thb>>(), size_of::<i64>());
        assert_eq!(size_of::<Money<Usd>>(), size_of::<i64>());

        let price = Money::<Thb>::from_minor(12_550).unwrap();
        let total = price.checked_mul_qty(3).unwrap();
        assert_eq!(total.minor(), 37_650);
        assert_eq!(total.to_string(), "376.50 THB");

        // 2.75% fee on 100.00 THB = 2.75 THB (275 satang)
        let base = Money::<Thb>::from_minor(10_000).unwrap();
        assert_eq!(base.fee_bps(275).unwrap().minor(), 275);
    }

    #[test]
    fn test_money_rejects_negative_and_overflow() {
        assert!(Money::<Thb>::from_minor(-1).is_err());
        let max = Money::<Thb>::from_minor(i64::MAX).unwrap();
        let one = Money::<Thb>::from_minor(1).unwrap();
        assert!(max.checked_add(one).is_err());
    }
}
