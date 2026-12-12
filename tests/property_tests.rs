//! Deterministic Property-Based Tests (ต่อยอดตรงจาก `rust-advance` บท 24!).
//!
//! ทดสอบ invariants ด้วย deterministic PRNG (reproducible 100% ทุกเครื่อง):
//! 1. Money arithmetic associativity, commutativity & fee monotonicity
//! 2. Booking `TimeRange` overlap symmetry & non-overlapping adjacency
//! 3. `PromptPay` QR CRC-16 self-consistency สำหรับยอดเงินสุ่ม 500 เคส
//! 4. HMAC-SHA256 webhook verify roundtrip + single-bit tamper detection
//! 5. FNV-1a shard index bounds

use chrono::{Duration, TimeZone, Utc};
use rust_api::domain::booking::TimeRange;
use rust_api::domain::money::{Money, Thb};
use rust_api::infra::cache::fnv1a_hash;
use rust_api::infra::payment_gateway::{
    crc16_ccitt_false, generate_promptpay_qr_payload, sign_webhook_header,
    verify_webhook_signature,
};

struct SimpleRng {
    state: u64,
}

impl SimpleRng {
    const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn gen_range_i64(&mut self, min: i64, max_inclusive: i64) -> i64 {
        let span = u64::try_from(max_inclusive - min + 1).expect("positive span");
        min + i64::try_from(self.next_u64() % span).unwrap()
    }
}

#[test]
fn prop_money_commutativity_and_roundtrip_sub_500_cases() {
    let mut rng = SimpleRng::new(0xA11C_E001);
    for case in 0..500 {
        let a_raw = rng.gen_range_i64(0, 10_000_000);
        let b_raw = rng.gen_range_i64(0, 10_000_000);
        let a = Money::<Thb>::from_minor(a_raw).unwrap();
        let b = Money::<Thb>::from_minor(b_raw).unwrap();

        let sum_ab = a.checked_add(b).unwrap();
        let sum_ba = b.checked_add(a).unwrap();
        assert_eq!(sum_ab, sum_ba, "commutativity failed at case {case}");
        assert_eq!(
            sum_ab.checked_sub(b).unwrap(),
            a,
            "add/sub roundtrip failed at case {case}"
        );

        // Fee monotonicity: higher bps must produce >= fee
        let fee_low = sum_ab.fee_bps(75).unwrap();
        let fee_high = sum_ab.fee_bps(275).unwrap();
        assert!(
            fee_high >= fee_low,
            "fee monotonicity failed at case {case}"
        );
    }
}

#[test]
fn prop_time_range_overlap_symmetry_and_adjacency_500_cases() {
    let mut rng = SimpleRng::new(0xB00B_0002);
    let anchor = Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0).unwrap();

    for case in 0..500 {
        let start1 = anchor + Duration::minutes(rng.gen_range_i64(0, 10_000));
        let dur1 = Duration::minutes(rng.gen_range_i64(30, 480));
        let r1 = TimeRange::new(start1, start1 + dur1).unwrap();

        let start2 = anchor + Duration::minutes(rng.gen_range_i64(0, 10_000));
        let dur2 = Duration::minutes(rng.gen_range_i64(30, 480));
        let r2 = TimeRange::new(start2, start2 + dur2).unwrap();

        // Symmetry: A overlaps B <=> B overlaps A
        assert_eq!(
            r1.overlaps(&r2),
            r2.overlaps(&r1),
            "overlap symmetry failed at case {case}"
        );

        // Reflexivity: non-empty range always overlaps itself
        assert!(r1.overlaps(&r1), "reflexivity failed at case {case}");

        // Back-to-back adjacent slot `[end1, end1 + 60m)` must NEVER overlap `[start1, end1)`
        let adjacent = TimeRange::new(r1.end_at, r1.end_at + Duration::minutes(60)).unwrap();
        assert!(
            !r1.overlaps(&adjacent),
            "adjacent non-overlap violated at case {case}"
        );
    }
}

#[test]
fn prop_promptpay_qr_crc_valid_for_500_random_amounts() {
    let mut rng = SimpleRng::new(0x5050_0003);
    for case in 0..500 {
        let amount = rng.gen_range_i64(100, 50_000_000);
        let qr = generate_promptpay_qr_payload("0812345678", amount);
        let (body, suffix) = qr.split_at(qr.len() - 4);
        let expected = format!("{:04X}", crc16_ccitt_false(body.as_bytes()));
        assert_eq!(suffix, expected, "PromptPay CRC mismatch at case {case}");
    }
}

#[test]
fn prop_webhook_hmac_rejects_any_single_byte_tamper_200_cases() {
    let mut rng = SimpleRng::new(0xDEAD_BEEF);
    let secret = "whsec_property_test_secret";
    let ts = 1_780_000_000_i64;

    for case in 0..200 {
        let len = usize::try_from(rng.gen_range_i64(16, 128)).unwrap();
        let mut body: Vec<u8> = (0..len)
            .map(|_| u8::try_from(rng.gen_range_i64(32, 126)).unwrap())
            .collect();

        let header = sign_webhook_header(secret, ts, &body);
        assert!(
            verify_webhook_signature(secret, &header, &body, ts + 5, 300).is_ok(),
            "valid signature rejected at case {case}"
        );

        // Flip 1 bit in a random byte -> MUST fail verification
        let idx = usize::try_from(rng.gen_range_i64(0, (len - 1) as i64)).unwrap();
        body[idx] ^= 0x01;
        assert!(
            verify_webhook_signature(secret, &header, &body, ts + 5, 300).is_err(),
            "tampered body accepted at case {case}"
        );
    }
}

#[test]
fn prop_fnv1a_shard_distribution_covers_all_16_shards() {
    let mut buckets = [0usize; 16];
    for i in 0..1_000_u64 {
        let key = format!("prd_item_{i:04}");
        let idx = (fnv1a_hash(key.as_bytes()) as usize) & 15;
        buckets[idx] += 1;
    }
    assert!(
        buckets.iter().all(|&count| count > 20),
        "uneven shard distribution: {buckets:?}"
    );
}
