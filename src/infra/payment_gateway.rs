//! Pluggable Payment Gateway Architecture (rust-advance Ch.04, 22).
//!
//! - Dynamic Dispatch (`Arc<dyn PaymentProvider>`) ใน `PaymentProviderRegistry`:
//!   สามารถเพิ่ม provider ใหม่ (Stripe / Omise / 2C2P) ได้โดยไม่ต้องแก้ `PaymentService`!
//! - `PromptPayProvider`: สร้าง `EMVCo` / Thai `PromptPay` QR payload พร้อม **Compile-Time CRC-16/CCITT-FALSE Lookup Table (`const fn`)**!
//! - HMAC-SHA256 Webhook Signer & Constant-Time Verifier พร้อม Replay-Window Timestamp Check!

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use hmac::{Hmac, Mac};
use serde_json::json;
use sha2::Sha256;
use uuid::Uuid;

use crate::domain::ids::PaymentId;
use crate::domain::money::CurrencyCode;
use crate::domain::payment::PaymentMethod;
use crate::error::{AppError, AppResult};

type HmacSha256 = Hmac<Sha256>;

/// Compile-time CRC-16/CCITT-FALSE lookup table สำหรับ `EMVCo` / Thai `PromptPay` QR (rust-advance Ch.04!)
const fn build_crc16_table() -> [u16; 256] {
    let mut table = [0u16; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = (i as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

const CRC16_TABLE: [u16; 256] = build_crc16_table();

/// คำนวณ CRC-16/CCITT-FALSE ด้วย lookup table ที่คำนวณไว้แล้วตอน compile (O(N), zero branches)
pub fn crc16_ccitt_false(bytes: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &b in bytes {
        let idx = ((crc >> 8) ^ u16::from(b)) as usize;
        crc = (crc << 8) ^ CRC16_TABLE[idx];
    }
    crc
}

fn emv_tlv(tag: &str, value: &str) -> String {
    format!("{tag}{:02}{value}", value.len())
}

/// สร้าง `EMVCo` Thai `PromptPay` QR payload พร้อม CRC-16 checksum ถูกต้องตามมาตรฐาน BOT/EMVCo
pub fn generate_promptpay_qr_payload(account: &str, amount_minor: i64) -> String {
    let digits: String = account.chars().filter(char::is_ascii_digit).collect();
    let formatted_target = if digits.len() == 10 && digits.starts_with('0') {
        // เบอร์มือถือไทย 08xxxxxxxx -> 00668xxxxxxxx (13 หลัก)
        format!("0066{}", &digits[1..])
    } else {
        digits
    };

    let target_tag = if formatted_target.len() >= 13 && !formatted_target.starts_with("0066") {
        "02" // National ID / Tax ID
    } else {
        "01" // Mobile number
    };

    let merchant_info = format!(
        "{}{}",
        emv_tlv("00", "A000000677010111"),
        emv_tlv(target_tag, &formatted_target)
    );

    let major = amount_minor / 100;
    let frac = amount_minor % 100;
    let amount_str = format!("{major}.{frac:02}");

    let payload_without_crc = format!(
        "{}{}{}{}{}{}{}6304",
        emv_tlv("00", "01"),            // Payload Format Indicator
        emv_tlv("01", "12"),            // Dynamic QR (one-time payment)
        emv_tlv("29", &merchant_info),  // PromptPay AID + Account
        emv_tlv("53", "764"),           // Currency 764 = THB
        emv_tlv("54", &amount_str),     // Transaction Amount
        emv_tlv("58", "TH"),            // Country Code
        emv_tlv("62", &emv_tlv("05", "RUSTAPI")), // Reference label
    );

    let crc = crc16_ccitt_false(payload_without_crc.as_bytes());
    format!("{payload_without_crc}{crc:04X}")
}

#[derive(Debug, Clone)]
pub struct ProviderIntentRequest {
    pub payment_id: PaymentId,
    pub amount_minor: i64,
    pub currency: CurrencyCode,
    pub description: String,
    pub card_token: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ProviderIntentResponse {
    pub provider_ref: String,
    pub fee_minor: i64,
    pub checkout_payload: serde_json::Value,
    /// ถ้า true (เช่น Wallet ตัดยอดทันที) สามารถ settle ได้เลย หรือรอ webhook ก็ได้
    pub instant_settle: bool,
}

#[derive(Debug, Clone)]
pub struct ProviderRefundResponse {
    pub refund_ref: String,
}

/// Dyn-compatible Payment Provider Trait (Open Plugin System — rust-advance Ch.22)
#[async_trait]
pub trait PaymentProvider: Send + Sync {
    fn method(&self) -> PaymentMethod;
    async fn create_intent(&self, req: &ProviderIntentRequest) -> AppResult<ProviderIntentResponse>;
    async fn refund(
        &self,
        provider_ref: &str,
        amount_minor: i64,
        currency: CurrencyCode,
    ) -> AppResult<ProviderRefundResponse>;
}

/// `PromptPay` QR Provider (รองรับ THB + `EMVCo` QR payload + Webhook settlement)
pub struct PromptPayProvider {
    account: String,
}

impl PromptPayProvider {
    pub fn new(account: impl Into<String>) -> Self {
        Self {
            account: account.into(),
        }
    }
}

#[async_trait]
impl PaymentProvider for PromptPayProvider {
    fn method(&self) -> PaymentMethod {
        PaymentMethod::Promptpay
    }

    async fn create_intent(&self, req: &ProviderIntentRequest) -> AppResult<ProviderIntentResponse> {
        if req.currency != CurrencyCode::Thb {
            return Err(AppError::PaymentProvider {
                provider: "promptpay",
                message: "PromptPay supports THB currency only".into(),
                retryable: false,
            });
        }
        let provider_ref = format!("pp_{}", Uuid::now_v7().simple());
        let qr_payload = generate_promptpay_qr_payload(&self.account, req.amount_minor);
        let fee_minor = req
            .currency
            .compute_fee_minor(req.amount_minor, PaymentMethod::Promptpay.fee_bps())?;

        Ok(ProviderIntentResponse {
            provider_ref: provider_ref.clone(),
            fee_minor,
            checkout_payload: json!({
                "type": "promptpay_qr",
                "provider_ref": provider_ref,
                "qr_payload": qr_payload,
                "account_masked": mask_account(&self.account),
                "amount_minor": req.amount_minor,
                "currency": req.currency,
            }),
            instant_settle: false,
        })
    }

    async fn refund(
        &self,
        provider_ref: &str,
        _amount_minor: i64,
        _currency: CurrencyCode,
    ) -> AppResult<ProviderRefundResponse> {
        Ok(ProviderRefundResponse {
            refund_ref: format!("rf_pp_{}_{}", provider_ref, &Uuid::now_v7().simple().to_string()[..8]),
        })
    }
}

/// Credit/Debit Card Provider (รองรับ THB/USD + card token validation + 3DS challenge payload)
pub struct CardProvider;

#[async_trait]
impl PaymentProvider for CardProvider {
    fn method(&self) -> PaymentMethod {
        PaymentMethod::Card
    }

    async fn create_intent(&self, req: &ProviderIntentRequest) -> AppResult<ProviderIntentResponse> {
        let token = req.card_token.as_deref().unwrap_or("tok_visa_4242");
        if !token.starts_with("tok_") || token.len() < 8 {
            return Err(AppError::PaymentProvider {
                provider: "card",
                message: "invalid card_token format (expected prefix 'tok_')".into(),
                retryable: false,
            });
        }
        let provider_ref = format!("ch_{}", Uuid::now_v7().simple());
        let fee_minor = req
            .currency
            .compute_fee_minor(req.amount_minor, PaymentMethod::Card.fee_bps())?;

        Ok(ProviderIntentResponse {
            provider_ref: provider_ref.clone(),
            fee_minor,
            checkout_payload: json!({
                "type": "card_3ds",
                "provider_ref": provider_ref,
                "card_token": token,
                "authorize_url": format!("https://pay.rustapi.local/3ds/{provider_ref}"),
                "amount_minor": req.amount_minor,
                "currency": req.currency,
            }),
            instant_settle: false,
        })
    }

    async fn refund(
        &self,
        provider_ref: &str,
        _amount_minor: i64,
        _currency: CurrencyCode,
    ) -> AppResult<ProviderRefundResponse> {
        Ok(ProviderRefundResponse {
            refund_ref: format!("rf_ch_{}_{}", provider_ref, &Uuid::now_v7().simple().to_string()[..8]),
        })
    }
}

/// Internal Digital Wallet Provider (0% fee + webhook or instant flow)
pub struct WalletProvider;

#[async_trait]
impl PaymentProvider for WalletProvider {
    fn method(&self) -> PaymentMethod {
        PaymentMethod::Wallet
    }

    async fn create_intent(&self, req: &ProviderIntentRequest) -> AppResult<ProviderIntentResponse> {
        let provider_ref = format!("wl_{}", Uuid::now_v7().simple());
        let fee_minor = req
            .currency
            .compute_fee_minor(req.amount_minor, PaymentMethod::Wallet.fee_bps())?;

        Ok(ProviderIntentResponse {
            provider_ref: provider_ref.clone(),
            fee_minor,
            checkout_payload: json!({
                "type": "wallet_transfer",
                "provider_ref": provider_ref,
                "payment_id": req.payment_id,
                "description": req.description,
            }),
            instant_settle: false,
        })
    }

    async fn refund(
        &self,
        provider_ref: &str,
        _amount_minor: i64,
        _currency: CurrencyCode,
    ) -> AppResult<ProviderRefundResponse> {
        Ok(ProviderRefundResponse {
            refund_ref: format!("rf_wl_{}_{}", provider_ref, &Uuid::now_v7().simple().to_string()[..8]),
        })
    }
}

/// Registry รวมทุก `Arc<dyn PaymentProvider>` (Dynamic Dispatch Plugin Pattern)
#[derive(Clone)]
pub struct PaymentProviderRegistry {
    providers: HashMap<PaymentMethod, Arc<dyn PaymentProvider>>,
}

impl PaymentProviderRegistry {
    pub fn with_defaults(promptpay_account: impl Into<String>) -> Self {
        let mut reg = Self {
            providers: HashMap::new(),
        };
        reg.register(Arc::new(PromptPayProvider::new(promptpay_account)));
        reg.register(Arc::new(CardProvider));
        reg.register(Arc::new(WalletProvider));
        reg
    }

    pub fn register(&mut self, provider: Arc<dyn PaymentProvider>) {
        self.providers.insert(provider.method(), provider);
    }

    pub fn get(&self, method: PaymentMethod) -> AppResult<Arc<dyn PaymentProvider>> {
        self.providers.get(&method).cloned().ok_or_else(|| {
            AppError::PaymentProvider {
                provider: method.as_str(),
                message: "payment provider is not configured".into(),
                retryable: false,
            }
        })
    }
}

fn mask_account(account: &str) -> String {
    let len = account.len();
    if len <= 4 {
        return "****".to_string();
    }
    format!("{}****{}", &account[..2], &account[len - 2..])
}

// ---------------------------------------------------------------------------
// HMAC-SHA256 Webhook Signing & Constant-Time Verification
// Header format: `X-Webhook-Signature: t=<unix_timestamp>,v1=<hex_hmac_sha256>`
// Signed message: `<unix_timestamp>.<raw_body_bytes>`
// ---------------------------------------------------------------------------

/// สร้างค่า header `X-Webhook-Signature` สำหรับ client / integration tests / provider simulator
pub fn sign_webhook_header(secret: &str, timestamp: i64, raw_body: &[u8]) -> String {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts keys of any length");
    mac.update(timestamp.to_string().as_bytes());
    mac.update(b".");
    mac.update(raw_body);
    let sig_hex = hex::encode(mac.finalize().into_bytes());
    format!("t={timestamp},v1={sig_hex}")
}

/// ตรวจสอบ HMAC-SHA256 signature แบบ constant-time พร้อมตรวจ replay timestamp window
pub fn verify_webhook_signature(
    secret: &str,
    signature_header: &str,
    raw_body: &[u8],
    now_unix: i64,
    max_skew_secs: i64,
) -> AppResult<()> {
    let mut timestamp: Option<i64> = None;
    let mut sig_hex: Option<&str> = None;

    // Zero-copy parsing ของ header `t=...,v1=...` (rust-advance Ch.07!)
    for part in signature_header.split(',') {
        let Some((k, v)) = part.trim().split_once('=') else {
            continue;
        };
        match k.trim() {
            "t" => timestamp = v.trim().parse::<i64>().ok(),
            "v1" => sig_hex = Some(v.trim()),
            _ => {}
        }
    }

    let (Some(ts), Some(hex_sig)) = (timestamp, sig_hex) else {
        return Err(AppError::InvalidWebhookSignature);
    };

    if (now_unix - ts).abs() > max_skew_secs {
        return Err(AppError::InvalidWebhookSignature);
    }

    let provided_bytes = hex::decode(hex_sig).map_err(|_| AppError::InvalidWebhookSignature)?;

    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts keys of any length");
    mac.update(ts.to_string().as_bytes());
    mac.update(b".");
    mac.update(raw_body);

    // `verify_slice` ใช้ constant-time comparison ป้องกัน timing side-channel attack!
    mac.verify_slice(&provided_bytes)
        .map_err(|_| AppError::InvalidWebhookSignature)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_promptpay_qr_and_crc16() {
        // มาตรฐาน check value ของ CRC-16/CCITT-FALSE สำหรับ "123456789" คือ 0x29B1
        assert_eq!(crc16_ccitt_false(b"123456789"), 0x29B1);

        let qr = generate_promptpay_qr_payload("0812345678", 15_000);
        assert!(qr.contains("A000000677010111"));
        assert!(qr.contains("0066812345678"));
        assert!(qr.contains("5406150.00"));
        assert!(qr.len() > 50);

        // ตรวจว่า 4 อักษรท้ายตรงกับ CRC ของส่วนก่อนหน้า
        let (body, crc_hex) = qr.split_at(qr.len() - 4);
        assert_eq!(format!("{:04X}", crc16_ccitt_false(body.as_bytes())), crc_hex);
    }

    #[test]
    fn test_webhook_hmac_verification_and_tamper_rejection() {
        let secret = "whsec_test_1234567890";
        let body = br#"{"event_id":"evt_1","event_type":"payment.succeeded","provider_ref":"pp_1"}"#;
        let now = 1_750_000_000_i64;
        let header = sign_webhook_header(secret, now, body);

        assert!(verify_webhook_signature(secret, &header, body, now + 10, 300).is_ok());

        // Tampered body must fail
        let tampered = br#"{"event_id":"evt_1","event_type":"payment.succeeded","provider_ref":"pp_9"}"#;
        assert!(verify_webhook_signature(secret, &header, tampered, now + 10, 300).is_err());

        // Replay outside timestamp window must fail
        assert!(verify_webhook_signature(secret, &header, body, now + 600, 300).is_err());
    }
}
