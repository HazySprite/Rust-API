# Rust Production API — E-Commerce, Payment & Booking 🦀⚡

REST API ระดับ Production ที่ต่อยอดองค์ความรู้จาก **[`rust-101`](../rust-101/README.md)** และ **[`rust-advance`](../rust-advance/README.md)** มาประยุกต์ใช้งานจริงในระบบ **E-Commerce + Unified Payment + Booking** ด้วย **Rust Edition 2024** (`#![forbid(unsafe_code)]`)

- **Web & Async:** `axum 0.8` + `tokio` + `tower-http` (Request ID, Tracing, Timeout, Body Limit, CORS, Sharded Rate Limit)
- **Database:** `sqlx 0.8` + **SQLite (WAL Mode + Embedded Migrations)** พร้อมแยก **Repository Traits** สำหรับสลับเป็น PostgreSQL ได้ทันที
- **Auth & Security:** **Argon2id** (รันบน `spawn_blocking`), **JWT HS256**, **RBAC** (`customer` / `admin`), **Idempotency Keys**, และ **HMAC-SHA256 Signed Webhooks** พร้อม replay window & deduplication ledger
- **Payments:** **Pluggable `PaymentProvider` Registry** รองรับ **PromptPay** (สร้าง EMVCo QR Payload พร้อม Compile-Time CRC-16), **Card**, และ **Wallet** ใช้ร่วมกันได้ทั้งฝั่ง E-Commerce Order และ Booking
- **API Docs:** **OpenAPI 3.1 + Vendored Swagger UI** (`/swagger-ui`) คอมไพล์แบบ offline ได้ 100%

---

## สารบัญ

- [การประยุกต์บทเรียนจาก `rust-101` & `rust-advance`](#การประยุกต์บทเรียนจาก-rust-101--rust-advance)
- [สถาปัตยกรรมระบบ & State Machines](#สถาปัตยกรรมระบบ--state-machines)
- [โครงสร้างโฟลเดอร์](#โครงสร้างโฟลเดอร์)
- [เริ่มต้นใช้งาน (Quickstart)](#เริ่มต้นใช้งาน-quickstart)
- [การตั้งค่า Environment Variables](#การตั้งค่า-environment-variables)
- [เอกสาร API Endpoints ทั้งหมด](#เอกสาร-api-endpoints-ทั้งหมด)
- [ตัวอย่างทดสอบ Flow จริงด้วย `curl`](#ตัวอย่างทดสอบ-flow-จริงด้วย-curl)
- [โครงสร้าง Error Response และ Error Codes](#โครงสร้าง-error-response-และ-error-codes)
- [ความปลอดภัย & การจัดการ Concurrency](#ความปลอดภัย--การจัดการ-concurrency)
- [การรันชุดทดสอบ (Testing & Verification)](#การรันชุดทดสอบ-testing--verification)
- [การต่อยอด (เพิ่ม Stripe/Omise & สลับไป PostgreSQL)](#การต่อยอด-เพิ่ม-stripeomise--สลับไป-postgresql)

---

## การประยุกต์บทเรียนจาก `rust-101` & `rust-advance`

| หัวข้อจาก `rust-101` / `rust-advance` | ตำแหน่งโค้ดจริงใน `rust-api` | สิ่งที่ได้ในระบบ Production |
| --- | --- | --- |
| **Type-State Pattern & `PhantomData`** (`rust-advance` บท 03) | [`src/domain/ecommerce.rs`](src/domain/ecommerce.rs), [`src/domain/booking.rs`](src/domain/booking.rs), [`src/domain/payment.rs`](src/domain/payment.rs), [`src/config.rs`](src/config.rs) | บังคับลำดับสถานะ `OrderFlow<State>`, `BookingFlow<State>`, `PaymentFlow<State>` และ required config fields ตอน **compile time** (0 bytes overhead) |
| **Sealed Trait & Compile-Time Units** (`rust-advance` บท 02, 03, 08) | [`src/domain/money.rs`](src/domain/money.rs) | `Money<Thb>` / `Money<Usd>` (`#[repr(transparent)]`, 8 bytes เท่า `i64`) ใช้ integer minor units (สตางค์/cents) ห้ามใช้ `f64` และห้ามบวกข้ามสกุลเงิน |
| **Declarative Macro & Newtype IDs** (`rust-101` บท 23, 29 + `rust-advance` บท 07, 08, 19) | [`src/domain/ids.rs`](src/domain/ids.rs) | `define_id!` สร้าง UUIDv7 IDs ที่มี prefix (`usr_`, `prd_`, `ord_`, `res_`, `bkg_`, `pay_`) พร้อม `Borrow<str>` ค้นหาใน `HashMap` แบบ 0 allocation |
| **Zero-Copy & `Cow<'_, str>`** (`rust-advance` บท 07) | [`src/domain/sanitize.rs`](src/domain/sanitize.rs), [`src/infra/payment_gateway.rs`](src/infra/payment_gateway.rs) | Normalize email/slug/text และ parse header `X-Webhook-Signature` แบบยืม slice ตรง (0 heap allocation ใน fast path) |
| **Const Generics & `const fn`** (`rust-advance` บท 04) | [`src/infra/cache.rs`](src/infra/cache.rs), [`src/infra/payment_gateway.rs`](src/infra/payment_gateway.rs) | `ShardedCache<V, const SHARDS: usize>` + inline `const { assert!(SHARDS.is_power_of_two()) }` + **Compile-Time CRC-16 Lookup Table** สำหรับ PromptPay QR |
| **Sharded `RwLock` Cache & Rate Limiter** (`rust-advance` บท 14, 25) | [`src/infra/cache.rs`](src/infra/cache.rs), [`src/api/middleware.rs`](src/api/middleware.rs) | 16-shard `RwLock` ลด lock contention สำหรับ Product Read Cache (พร้อม lazy TTL) และ Fixed-Window Rate Limiter |
| **Lock-Free Cache-Padded Atomics & CAS** (`rust-advance` บท 08, 15, 16, 25) | [`src/infra/metrics.rs`](src/infra/metrics.rs) | `#[repr(align(64))]` กัน CPU false sharing + `compare_exchange_weak` วัด `peak_request_latency_us` แบบ lock-free |
| **Dynamic Dispatch (`dyn Trait`) & Enum Dispatch** (`rust-advance` บท 22) | [`src/infra/payment_gateway.rs`](src/infra/payment_gateway.rs), [`src/infra/db/repositories.rs`](src/infra/db/repositories.rs) | `Arc<dyn PaymentProvider>` สำหรับ open plugin registry + `PaymentMethod` enum dispatch สำหรับค่าธรรมเนียม (bps) + Repository Traits |
| **Structured Error Architecture** (`rust-101` บท 26, 28 + `rust-advance` บท 21) | [`src/error.rs`](src/error.rs) | `thiserror` + `is_retryable()` + `format_error_chain()` + `IntoResponse` JSON error envelope โดยไม่รั่ว SQL หรือ stack trace |
| **Tokio Async, `spawn_blocking` & Graceful Shutdown** (`rust-101` บท 21, 31) | [`src/infra/auth.rs`](src/infra/auth.rs), [`src/lib.rs`](src/lib.rs), [`src/main.rs`](src/main.rs) | Argon2id ไม่ block async worker threads + Background Booking Hold Reaper + ปิดเซิร์ฟเวอร์สะอาดเมื่อรับ `SIGINT`/`SIGTERM` |
| **Advanced Testing (`compile_fail` + Property + E2E)** (`rust-101` บท 24, 30 + `rust-advance` บท 24) | [`tests/property_tests.rs`](tests/property_tests.rs), [`tests/api_e2e.rs`](tests/api_e2e.rs) | ทดสอบครบ Unit, `compile_fail` doctests, Property-Based 1,700+ cases และ Concurrent Race E2E |

---

## สถาปัตยกรรมระบบ & State Machines

### Layered Architecture

```mermaid
flowchart TD
    Client["Client / Swagger UI / Webhook Sender"] --> Middleware["Tower Middleware (Request ID, Trace, Timeout, Body Limit, CORS, Rate Limit, Metrics)"]
    Middleware --> API["API Layer (Axum Handlers + AuthUser / AdminUser / Idempotency Extractors)"]
    API --> Services["Service Layer (Auth, Ecommerce, Booking, Payment + Idempotency Ledger)"]
    Services --> Domain["Domain Layer (Type-State Flows, Money<C>, TimeRange, Newtype IDs, Cow Sanitize)"]
    Services --> Cache["16-Shard RwLock Product Cache"]
    Services --> Providers["PaymentProviderRegistry (PromptPay / Card / Wallet + HMAC Verifier)"]
    Services --> RepoTraits["Repository Traits (Swappable DB Boundary)"]
    RepoTraits --> SQLite["SQLite Store (ACID Transactions, WAL Mode, Migrations)"]
    Reaper["Background Tokio Booking-Hold Reaper"] --> Services
```

### Type-State Lifecycles (บังคับลำดับตั้งแต่ตอน Compile)

**E-Commerce Order (`OrderFlow<State>`):**
```mermaid
stateDiagram-v2
    [*] --> Draft
    Draft --> PendingPayment: submit()
    PendingPayment --> Paid: mark_paid() via Webhook
    PendingPayment --> Cancelled: cancel() + restore stock
    Paid --> Shipped: ship(tracking) [Admin]
    Paid --> Refunded: refund() + restore stock
    Shipped --> Completed: complete()
```

**Booking (`BookingFlow<State>`):**
```mermaid
stateDiagram-v2
    [*] --> Held: create_booking() [TTL hold]
    Held --> Confirmed: confirm() via Webhook
    Held --> Expired: expire_stale_holds() [Reaper]
    Held --> Cancelled: cancel()
    Confirmed --> CheckedIn: check_in() [Admin]
    Confirmed --> Cancelled: cancel() / refund()
    CheckedIn --> Completed: complete() [Admin]
```

**Unified Payment (`PaymentFlow<State>`):**
```mermaid
stateDiagram-v2
    [*] --> Pending: create_intent()
    Pending --> Succeeded: Webhook payment.succeeded
    Pending --> Failed: Webhook payment.failed
    Succeeded --> Refunded: refund()
```

---

## โครงสร้างโฟลเดอร์

```text
rust-api/
├── Cargo.toml                         # Edition 2024, unsafe_code = "forbid", clippy::pedantic
├── .env.example                       # ตัวอย่างค่าตั้งค่าทั้งหมด (พร้อม admin seed สำหรับ dev)
├── Dockerfile                         # Multi-stage production container build
├── docker-compose.yml                 # Docker Compose พร้อม persistent SQLite volume
├── migrations/
│   └── 0001_initial_schema.sql        # 8 ตาราง: users, products, orders, order_items, bookable_resources, bookings, payments, idempotency_keys, webhook_events
├── src/
│   ├── main.rs                        # Boot tracing, config, migrations, admin seed, reaper & graceful shutdown
│   ├── lib.rs                         # Library exports + spawn_booking_hold_reaper()
│   ├── config.rs                      # AppConfig + Type-State AppConfigBuilder
│   ├── error.rs                       # AppError, is_retryable(), format_error_chain(), ErrorEnvelope
│   ├── domain/
│   │   ├── ids.rs                     # define_id! macro (UserId, ProductId, OrderId, ResourceId, BookingId, PaymentId)
│   │   ├── money.rs                   # Sealed Currency trait + Money<Thb> / Money<Usd>
│   │   ├── sanitize.rs                # Zero-copy Cow<'_, str> normalizers
│   │   ├── user.rs                    # User, UserRole, UserProfile
│   │   ├── ecommerce.rs               # Product, Order, OrderItem, OrderFlow<State>
│   │   ├── booking.rs                 # BookableResource, TimeRange, Booking, BookingFlow<State>
│   │   └── payment.rs                 # Payment, PaymentMethod, PaymentTarget, PaymentFlow<State>, WebhookPayload
│   ├── infra/
│   │   ├── auth.rs                    # Argon2id (spawn_blocking) + JWT HS256
│   │   ├── cache.rs                   # ShardedCache<V, 16> & ShardedRateLimiter<16>
│   │   ├── metrics.rs                 # Lock-free CachePaddedAtomic metrics + CAS peak latency
│   │   ├── payment_gateway.rs         # PromptPay (EMVCo CRC-16), Card, Wallet + HMAC-SHA256 signer/verifier
│   │   └── db/
│   │       ├── mod.rs                 # SQLite WAL pool + sqlx::migrate! + connect_test_sqlite()
│   │       ├── repositories.rs        # 6 async Repository traits
│   │       └── sqlite.rs              # ACID transactional SQLite implementation
│   ├── services/
│   │   ├── mod.rs                     # run_idempotent() + SHA-256 request fingerprinting
│   │   ├── auth_service.rs
│   │   ├── ecommerce_service.rs
│   │   ├── booking_service.rs
│   │   └── payment_service.rs
│   └── api/
│       ├── mod.rs                     # Axum Router + Swagger UI + Tower middleware stack
│       ├── state.rs                   # AppState dependency wiring
│       ├── extractors.rs              # AuthUser, AdminUser, OptionalIdempotencyKey
│       ├── middleware.rs              # Rate limiter + latency CAS metrics middleware
│       ├── openapi.rs                 # OpenAPI 3.1 schema + Bearer auth security addon
│       └── handlers/                  # health, auth, products, orders, bookings, payments
└── tests/
    ├── api_e2e.rs                     # Full HTTP + SQLite E2E & concurrency race tests
    └── property_tests.rs              # Deterministic property-based invariant tests
```

---

## เริ่มต้นใช้งาน (Quickstart)

### 1. รันบนเครื่องทันที (ไม่ต้องติดตั้ง Database หรือ Docker)

ต้องมี Rust toolchain ที่รองรับ **Edition 2024** (`rustc 1.85+`):

```bash
# คัดลอกไฟล์ตั้งค่า (หรือข้ามก็ได้ — มีค่า default พร้อมรัน)
cp .env.example .env

# รันเซิร์ฟเวอร์ (สร้างโฟลเดอร์ data/rust_api.db และรัน SQL migrations ให้อัตโนมัติ)
cargo run
```

เมื่อเซิร์ฟเวอร์เริ่มทำงาน เปิดดูและทดลองยิง API ได้ทันทีที่:
- **Swagger UI:** `http://127.0.0.1:3000/swagger-ui`
- **OpenAPI JSON:** `http://127.0.0.1:3000/api-docs/openapi.json`
- **Health Ready:** `http://127.0.0.1:3000/health/ready`
- **Metrics:** `http://127.0.0.1:3000/metrics`

### 2. รันด้วย Docker Compose

```bash
docker compose up --build
```

ข้อมูล SQLite จะถูกเก็บถาวรไว้ใน Docker volume `rust_api_data` (`/app/data/rust_api.db`)

---

## การตั้งค่า Environment Variables

| ตัวแปร | ค่าเริ่มต้น | คำอธิบาย |
| --- | --- | --- |
| `APP_HOST` | `0.0.0.0` | IP ที่ bind เซิร์ฟเวอร์ |
| `APP_PORT` | `3000` | พอร์ต HTTP |
| `RUST_LOG` | `rust_api=info,tower_http=info,sqlx=warn` | ตัวกรอง log level ของ `tracing` |
| `LOG_FORMAT` | *(ว่าง = human readable)* | ตั้งเป็น `json` เพื่อพิมพ์ structured JSON logs สำหรับ production |
| `DATABASE_URL` | `sqlite://data/rust_api.db?mode=rwc` | URL สำหรับเชื่อมต่อ SQLite |
| `DB_MAX_CONNECTIONS` | `10` | จำนวน connection สูงสุดใน pool |
| `JWT_SECRET` | *(dev default — ต้องเปลี่ยนใน prod)* | Secret สำหรับเซ็น JWT HS256 (อย่างน้อย 16 ตัวอักษร) |
| `JWT_TTL_SECONDS` | `86400` | อายุ JWT (วินาที, ค่าเริ่มต้น 24 ชั่วโมง) |
| `WEBHOOK_SECRET` | *(dev default — ต้องเปลี่ยนใน prod)* | Secret สำหรับตรวจ `X-Webhook-Signature` (อย่างน้อย 12 ตัวอักษร) |
| `PROMPTPAY_ACCOUNT` | `0812345678` | เบอร์มือถือหรือเลขประจำตัวผู้เสียภาษีสำหรับสร้าง PromptPay QR |
| `BOOKING_HOLD_TTL_SECONDS` | `900` | ระยะเวลาล็อก slot ระหว่างรอจ่ายเงิน (วินาที, ค่าเริ่มต้น 15 นาที) |
| `REAPER_INTERVAL_SECONDS` | `30` | ความถี่ที่ Background Reaper กวาด booking hold ที่หมดอายุ |
| `RATE_LIMIT_PER_MINUTE` | `120` | จำนวน request สูงสุดต่อนาทีต่อ client IP |
| `REQUEST_TIMEOUT_SECONDS` | `15` | HTTP request timeout (วินาที) |
| `SEED_ADMIN_EMAIL` | *(optional)* | อีเมล Admin ตั้งต้นที่จะถูก seed อัตโนมัติตอน boot |
| `SEED_ADMIN_PASSWORD` | *(optional)* | รหัสผ่าน Admin ตั้งต้น (อย่างน้อย 8 ตัวอักษร) |

---

## เอกสาร API Endpoints ทั้งหมด

> **หมายเหตุเรื่องจำนวนเงิน:** ทุกยอดเงิน (`price_minor`, `hourly_rate_minor`, `total_minor`, `amount_minor`, `fee_minor`) ใช้ **จำนวนเต็มหน่วยย่อย (minor units)** เช่น `THB` `150.00 บาท = 15000 สตางค์` เพื่อหลีกเลี่ยง floating-point rounding bug

### 1. Observability & Documentation
| Method | Path | Auth | คำอธิบาย |
| --- | --- | --- | --- |
| `GET` | `/health/live` | Public | Liveness probe |
| `GET` | `/health/ready` | Public | Readiness probe (ตรวจการเชื่อมต่อ SQLite) |
| `GET` | `/metrics` | Public | Lock-free atomic metrics snapshot |
| `GET` | `/swagger-ui` | Public | Interactive Swagger UI |
| `GET` | `/api-docs/openapi.json` | Public | OpenAPI 3.1 JSON spec |

### 2. Auth & RBAC
| Method | Path | Auth | คำอธิบาย |
| --- | --- | --- | --- |
| `POST` | `/api/v1/auth/register` | Public | สมัครสมาชิก (`customer`) + คืน JWT |
| `POST` | `/api/v1/auth/login` | Public | เข้าสู่ระบบด้วย Argon2id + คืน JWT |
| `GET` | `/api/v1/auth/me` | Bearer | ดูโปรไฟล์ผู้ใช้ปัจจุบัน |

### 3. E-Commerce (Products & Orders)
| Method | Path | Auth | Idempotency | คำอธิบาย |
| --- | --- | --- | --- | --- |
| `GET` | `/api/v1/products` | Public | - | รายการสินค้า (`?category=&search=&limit=&offset=`) |
| `GET` | `/api/v1/products/{id}` | Public | - | ดูสินค้า (ผ่าน 16-shard cache + นับ hit/miss) |
| `POST` | `/api/v1/products` | **Admin** | - | สร้างสินค้าใหม่ |
| `PATCH` | `/api/v1/products/{id}` | **Admin** | - | แก้ไขสินค้า/ราคา/สต็อก + invalidate cache |
| `POST` | `/api/v1/orders` | Bearer | `Idempotency-Key` | สร้างคำสั่งซื้อ + หักสต็อกแบบ atomic |
| `GET` | `/api/v1/orders` | Bearer | - | ดูคำสั่งซื้อของตัวเอง (Admin เห็นทั้งหมด) |
| `GET` | `/api/v1/orders/{id}` | Owner / Admin | - | ดูรายละเอียดคำสั่งซื้อ |
| `POST` | `/api/v1/orders/{id}/ship` | **Admin** | - | เปลี่ยนสถานะ `paid → shipped` พร้อม tracking code |
| `POST` | `/api/v1/orders/{id}/complete` | Owner / Admin | - | เปลี่ยนสถานะ `shipped → completed` |
| `POST` | `/api/v1/orders/{id}/cancel` | Owner / Admin | - | ยกเลิก `pending_payment → cancelled` + **คืนสต็อกอัตโนมัติ** |

### 4. Booking (Resources, Availability & Holds)
| Method | Path | Auth | Idempotency | คำอธิบาย |
| --- | --- | --- | --- | --- |
| `GET` | `/api/v1/resources` | Public | - | รายการทรัพยากร (`?resource_type=&limit=&offset=`) |
| `GET` | `/api/v1/resources/{id}` | Public | - | ดูรายละเอียดห้อง/สนาม/คลาส |
| `POST` | `/api/v1/resources` | **Admin** | - | สร้างทรัพยากรที่เปิดให้จอง |
| `GET` | `/api/v1/resources/{id}/availability` | Public | - | เช็กช่วงเวลาว่าง (`?from=RFC3339&to=RFC3339`) |
| `POST` | `/api/v1/bookings` | Bearer | `Idempotency-Key` | จอง slot แบบ `held` พร้อม TTL กันทับซ้อน `[start, end)` |
| `GET` | `/api/v1/bookings` | Bearer | - | ดูรายการจองของตัวเอง (Admin เห็นทั้งหมด) |
| `GET` | `/api/v1/bookings/{id}` | Owner / Admin | - | ดูรายละเอียดการจอง |
| `POST` | `/api/v1/bookings/{id}/check-in` | **Admin** | - | เปลี่ยนสถานะ `confirmed → checked_in` |
| `POST` | `/api/v1/bookings/{id}/complete` | **Admin** | - | เปลี่ยนสถานะ `checked_in → completed` |
| `POST` | `/api/v1/bookings/{id}/cancel` | Owner / Admin | - | ยกเลิกการจองและปล่อย slot คืนทันที |

### 5. Unified Payments & Signed Webhooks
| Method | Path | Auth | Idempotency | คำอธิบาย |
| --- | --- | --- | --- | --- |
| `POST` | `/api/v1/payments/intents` | Bearer | `Idempotency-Key` | สร้าง Payment Intent ให้ `order` หรือ `booking` (`promptpay` / `card` / `wallet`) |
| `GET` | `/api/v1/payments` | Bearer | - | ดูรายการชำระเงินของตัวเอง |
| `GET` | `/api/v1/payments/{id}` | Owner / Admin | - | ดูรายละเอียดรายการชำระเงิน |
| `POST` | `/api/v1/payments/webhooks/{provider}` | **HMAC-SHA256** | `event_id` ledger | รับแจ้งผลการชำระเงิน + อัปเดต Payment & Order/Booking ใน transaction เดียว |
| `POST` | `/api/v1/payments/{id}/refund` | Owner / Admin | - | คืนเงิน `succeeded → refunded` + คืนสต็อก Order หรือยกเลิก Booking |

---

## ตัวอย่างทดสอบ Flow จริงด้วย `curl`

### Flow A: E-Commerce + PromptPay QR + Signed Webhook + Ship

```bash
# 1. Login เป็น Admin (ค่าจาก .env.example)
ADMIN_TOKEN=$(curl -s -X POST http://127.0.0.1:3000/api/v1/auth/login \
  -H 'Content-Type: application/json' \
  -d '{"email":"admin@rustapi.local","password":"AdminPassword123!"}' | jq -r .access_token)

# 2. Admin สร้างสินค้า (3,500.00 THB = 350000 สตางค์, สต็อก 10 ชิ้น)
PRODUCT_ID=$(curl -s -X POST http://127.0.0.1:3000/api/v1/products \
  -H "Authorization: Bearer $ADMIN_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"sku":"RUST-KB-75","name":"Mechanical Keyboard 75%","category":"electronics","price_minor":350000,"stock_qty":10}' | jq -r .id)

# 3. ลูกค้าสมัครสมาชิก
USER_TOKEN=$(curl -s -X POST http://127.0.0.1:3000/api/v1/auth/register \
  -H 'Content-Type: application/json' \
  -d '{"email":"alice@example.com","full_name":"Alice","password":"UserPassword123!"}' | jq -r .access_token)

# 4. ลูกค้าสร้าง Order พร้อม Idempotency-Key (ยิงซ้ำด้วย key เดิมจะได้ order เดิม ไม่หักสต็อกซ้ำ!)
ORDER_ID=$(curl -s -X POST http://127.0.0.1:3000/api/v1/orders \
  -H "Authorization: Bearer $USER_TOKEN" \
  -H "Idempotency-Key: ord-idem-001" \
  -H 'Content-Type: application/json' \
  -d "{\"items\":[{\"product_id\":\"$PRODUCT_ID\",\"quantity\":1}],\"shipping_address\":\"99 Rama IX, Bangkok\"}" | jq -r .id)

# 5. สร้าง PromptPay Payment Intent (จะได้ EMVCo QR Payload พร้อม CRC-16 ใน checkout_payload.qr_payload)
PAY_RESP=$(curl -s -X POST http://127.0.0.1:3000/api/v1/payments/intents \
  -H "Authorization: Bearer $USER_TOKEN" \
  -H "Idempotency-Key: pay-idem-001" \
  -H 'Content-Type: application/json' \
  -d "{\"target_type\":\"order\",\"target_id\":\"$ORDER_ID\",\"provider\":\"promptpay\"}")
echo "$PAY_RESP" | jq .
PROVIDER_REF=$(echo "$PAY_RESP" | jq -r .provider_ref)

# 6. จำลอง Payment Gateway ยิง Signed HMAC-SHA256 Webhook แจ้งชำระเงินสำเร็จ
TS=$(date +%s)
BODY="{\"event_id\":\"evt_ord_001\",\"event_type\":\"payment.succeeded\",\"provider_ref\":\"$PROVIDER_REF\"}"
SIG=$(printf "%s.%s" "$TS" "$BODY" | openssl dgst -sha256 -hmac "whsec_dev_change_me_in_production" | awk '{print $2}')

curl -s -X POST http://127.0.0.1:3000/api/v1/payments/webhooks/promptpay \
  -H 'Content-Type: application/json' \
  -H "X-Webhook-Signature: t=$TS,v1=$SIG" \
  -d "$BODY" | jq .

# 7. Admin จัดส่งสินค้า (Paid -> Shipped)
curl -s -X POST "http://127.0.0.1:3000/api/v1/orders/$ORDER_ID/ship" \
  -H "Authorization: Bearer $ADMIN_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"tracking_code":"TH-EMS-20260001"}' | jq .
```

### Flow B: Booking + Availability + Card Payment + Check-In

```bash
# 1. Admin สร้างห้องประชุม (800.00 THB/ชม. = 80000 สตางค์, capacity = 1)
RES_ID=$(curl -s -X POST http://127.0.0.1:3000/api/v1/resources \
  -H "Authorization: Bearer $ADMIN_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"code":"CONF-A","name":"Executive Room A","resource_type":"meeting_room","hourly_rate_minor":80000,"capacity":1}' | jq -r .id)

# 2. จองช่วงเวลา 2 ชั่วโมง (ได้สถานะ held พร้อม hold_expires_at)
BOOKING_ID=$(curl -s -X POST http://127.0.0.1:3000/api/v1/bookings \
  -H "Authorization: Bearer $USER_TOKEN" \
  -H "Idempotency-Key: bkg-idem-001" \
  -H 'Content-Type: application/json' \
  -d "{\"resource_id\":\"$RES_ID\",\"start_at\":\"2027-01-15T09:00:00Z\",\"end_at\":\"2027-01-15T11:00:00Z\",\"guest_count\":1}" | jq -r .id)

# 3. สร้าง Card Payment Intent (ค่าธรรมเนียม 2.75% คำนวณด้วย integer arithmetic)
BKG_REF=$(curl -s -X POST http://127.0.0.1:3000/api/v1/payments/intents \
  -H "Authorization: Bearer $USER_TOKEN" \
  -H 'Content-Type: application/json' \
  -d "{\"target_type\":\"booking\",\"target_id\":\"$BOOKING_ID\",\"provider\":\"card\",\"card_token\":\"tok_visa_4242\"}" | jq -r .provider_ref)

# 4. ยิง Signed Webhook -> Booking เปลี่ยนเป็น confirmed อัตโนมัติ
TS=$(date +%s)
BODY="{\"event_id\":\"evt_bkg_001\",\"event_type\":\"payment.succeeded\",\"provider_ref\":\"$BKG_REF\"}"
SIG=$(printf "%s.%s" "$TS" "$BODY" | openssl dgst -sha256 -hmac "whsec_dev_change_me_in_production" | awk '{print $2}')

curl -s -X POST http://127.0.0.1:3000/api/v1/payments/webhooks/card \
  -H 'Content-Type: application/json' \
  -H "X-Webhook-Signature: t=$TS,v1=$SIG" \
  -d "$BODY" | jq .

# 5. Admin เช็กอินลูกค้า (Confirmed -> CheckedIn)
curl -s -X POST "http://127.0.0.1:3000/api/v1/bookings/$BOOKING_ID/check-in" \
  -H "Authorization: Bearer $ADMIN_TOKEN" | jq .
```

---

## โครงสร้าง Error Response และ Error Codes

ทุก error จาก API จะถูกแปลงผ่าน `AppError::into_response()` เป็นรูปแบบ JSON คงที่เหมือนกันทุก endpoint:

```json
{
  "error": {
    "code": "INSUFFICIENT_STOCK",
    "message": "insufficient stock for product 'Rust Edition Keyboard' (requested 2, available 1)",
    "retryable": false
  }
}
```

| HTTP Status | `error.code` | `retryable` | สาเหตุ |
| --- | --- | --- | --- |
| `400` | `VALIDATION_ERROR` | `false` | ข้อมูล input ไม่ถูกต้อง (เช่น email ผิดรูปแบบ, ระยะเวลาจอง < 30 นาที, ค่าติดลบ) |
| `401` | `UNAUTHORIZED` | `false` | ไม่มีหรือ JWT ไม่ถูกต้อง / หมดอายุ / รหัสผ่านผิด |
| `401` | `INVALID_WEBHOOK_SIGNATURE` | `false` | ลายเซ็น `X-Webhook-Signature` ไม่ตรง หรือ timestamp เกิน ±300 วินาที |
| `403` | `FORBIDDEN` | `false` | สิทธิ์ไม่พอ (ไม่ใช่เจ้าของ resource หรือไม่ใช่ Admin) |
| `404` | `NOT_FOUND` | `false` | ไม่พบ record ตาม ID ที่ระบุ |
| `409` | `INSUFFICIENT_STOCK` | `false` | สต็อกสินค้าไม่เพียงพอขณะหักสต็อกแบบ atomic |
| `409` | `SLOT_CONFLICT` | `false` | ช่วงเวลาจองทับซ้อนเกิน `capacity` ของ resource |
| `409` | `BOOKING_HOLD_EXPIRED` | `false` | เกินเวลา hold ที่กำหนดไว้ก่อนชำระเงิน |
| `409` | `IDEMPOTENCY_CONFLICT` | `false` | ใช้ `Idempotency-Key` เดิมกับ request payload ที่ต่างจากครั้งแรก |
| `409` | `INVALID_STATE_TRANSITION` | `false` | พยายามเปลี่ยนสถานะข้ามขั้นตอน (เช่น ship order ที่ยังไม่จ่ายเงิน) |
| `429` | `RATE_LIMIT_EXCEEDED` | **`true`** | ยิง request เกินโควตาต่อนาที (ดู header `Retry-After`) |
| `502` | `PAYMENT_PROVIDER_ERROR` | `true/false` | Payment provider ปฏิเสธคำขอหรือมีปัญหาชั่วคราว |
| `503` / `500` | `DATABASE_ERROR` / `INTERNAL_ERROR` | `true` (เฉพาะ DB busy) | ข้อผิดพลาดฝั่งระบบภายใน (ซ่อน SQL details จาก client และ log error chain เต็มไว้ฝั่ง server) |

---

## ความปลอดภัย & การจัดการ Concurrency

1. **Zero `unsafe` Code:** บังคับ `[lints.rust] unsafe_code = "forbid"` ทั้งโปรเจกต์
2. **ป้องกัน Overselling (E-Commerce):** ใช้ ACID transaction + conditional SQL update `UPDATE products SET stock_qty = stock_qty - ? WHERE id = ? AND stock_qty >= ? AND is_active = 1` และรวม duplicate item ด้วย `BTreeMap` เพื่อลำดับ lock ที่ deterministic
3. **ป้องกัน Double-Booking:** ใช้ half-open interval `[start_at, end_at)` ร่วมกับ fixed-width microsecond UTC timestamps (`YYYY-MM-DDTHH:MM:SS.ffffffZ`) เพื่อให้ SQLite `<` / `>` comparison แม่นยำถึงระดับไมโครวินาที พร้อมกวาด expired holds ก่อนตรวจ capacity ทุกครั้ง
4. **ป้องกัน Replay & Timing Attack บน Webhook:** ตรวจ `X-Webhook-Signature: t=<unix>,v1=<hex>` ด้วย HMAC-SHA256 constant-time comparison (`hmac::Mac::verify_slice`), จำกัด timestamp skew ±300 วินาที และบันทึก `event_id` ลงตาราง `webhook_events` ใน transaction เดียวกับการอัปเดต Payment + Order/Booking
5. **Non-Blocking Password Hashing:** Argon2id ถูกส่งไปรันบน `tokio::task::spawn_blocking` เพื่อไม่ให้ CPU-intensive hashing ขวาง async event loop
6. **Client ไม่สามารถปลอมยอดเงินได้:** `POST /api/v1/payments/intents` อ่านยอดเงินและสกุลเงินจาก Order/Booking ในฐานข้อมูลโดยตรงเสมอ

---

## การรันชุดทดสอบ (Testing & Verification)

```bash
# รันทุกชุดทดสอบ (Unit + E2E Integration + Property-Based + Doctests & compile_fail)
cargo test

# ตรวจ Clippy แบบเข้มงวด (เปิด clippy::pedantic)
cargo clippy --all-targets -- -D warnings

# สร้างและเปิดเอกสาร rustdoc
cargo doc --no-deps --open

# Build release binary สำหรับ production
cargo build --release --bin rust-api
```

**สรุปชุดทดสอบที่มีในโปรเจกต์ (รวม 32 tests):**
- **17 Unit Tests** (`src/**`): ตรวจ `Money<C>` zero-overhead & overflow, Newtype IDs + `Borrow<str>`, `Cow` zero-copy fast path, Type-State flows, PromptPay EMVCo CRC-16, HMAC signature verification, Sharded Cache TTL, Rate Limiter, Cache-Line 64-byte alignment + CAS peak latency และ Argon2id + JWT roundtrip
- **3 End-to-End Integration Tests** ([`tests/api_e2e.rs`](tests/api_e2e.rs)): ทดสอบผ่าน Axum router + in-memory SQLite + real migrations ครบทั้ง Auth/RBAC, Idempotency replay/conflict, **Concurrent oversell race**, PromptPay/Card/Wallet intents, HMAC tamper & deduplication, Refund + stock restore, Booking overlap conflict, Check-in และ Hold Reaper
- **5 Property-Based Tests** ([`tests/property_tests.rs`](tests/property_tests.rs)): สุ่มทดสอบ 1,700+ เคสด้วย deterministic PRNG สำหรับสมบัติทางคณิตศาสตร์ของ `Money`, `TimeRange`, PromptPay CRC-16, single-bit HMAC tamper detection และ FNV-1a 16-shard distribution
- **7 Doctests (รวม 5 `compile_fail` doctests):** ยืนยันอัตโนมัติว่าการใช้ `OrderFlow`, `BookingFlow`, `PaymentFlow`, `Money<Thb> + Money<Usd>` และ `AppConfigBuilder` ผิดกฎจะ **compile ไม่ผ่านจริง**

---

## การต่อยอด (เพิ่ม Stripe/Omise & สลับไป PostgreSQL)

### เพิ่ม Payment Gateway ภายนอก (เช่น Stripe / Omise / 2C2P)
1. Implement trait `PaymentProvider` ใน [`src/infra/payment_gateway.rs`](src/infra/payment_gateway.rs)
2. ลงทะเบียนเข้า `PaymentProviderRegistry::register(...)` ใน [`src/api/state.rs`](src/api/state.rs) — ไม่ต้องแก้ไข `PaymentService` หรือ HTTP handlers

### สลับฐานข้อมูลจาก SQLite เป็น PostgreSQL
1. เพิ่ม feature `"postgres"` ให้ `sqlx` ใน [`Cargo.toml`](Cargo.toml)
2. สร้าง `src/infra/db/postgres.rs` ที่ implement 6 Repository traits จาก [`src/infra/db/repositories.rs`](src/infra/db/repositories.rs) โดยใช้ `SELECT ... FOR UPDATE` ภายใน `PgPool` transaction
3. สลับการ inject ใน [`src/api/state.rs`](src/api/state.rs) — โค้ด Domain, Type-State, Services และ Axum API ทั้งหมดใช้งานต่อได้ทันทีโดยไม่ต้องแก้ logic!
