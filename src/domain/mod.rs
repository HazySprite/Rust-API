//! Domain Layer: Pure Business Entities, Value Objects & Type-State Machines.
//!
//! นำแนวคิดหลักจาก Rust-101 และ Rust-Advance มาใช้จริง:
//! - `ids`: Strongly-typed `#[repr(transparent)]` Newtype IDs + `Borrow<str>` + `macro_rules!`
//! - `money`: Sealed `Currency` trait + `Money<C>` (`PhantomData<C>`, integer minor units)
//! - `sanitize`: Zero-copy `Cow<'_, str>` input normalization
//! - `ecommerce`, `booking`, `payment`: Type-State Lifecycle Machines ("Make illegal states unrepresentable")

pub mod booking;
pub mod ecommerce;
pub mod ids;
pub mod money;
pub mod payment;
pub mod sanitize;
pub mod user;
