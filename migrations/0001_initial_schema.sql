-- ============================================================================
-- Rust API Initial Schema: Auth + E-Commerce + Booking + Unified Payments
-- Money amounts are ALWAYS stored in integer minor units (e.g. satang for THB).
-- Timestamps are stored in RFC 3339 UTC strings for lossless Chrono parsing.
-- ============================================================================

PRAGMA foreign_keys = ON;

-- 1. Users & RBAC
CREATE TABLE IF NOT EXISTS users (
    id              TEXT PRIMARY KEY NOT NULL,
    email           TEXT NOT NULL UNIQUE,
    full_name       TEXT NOT NULL,
    password_hash   TEXT NOT NULL,
    role            TEXT NOT NULL CHECK (role IN ('customer', 'admin')),
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_users_email ON users(email);

-- 2. E-Commerce: Products
CREATE TABLE IF NOT EXISTS products (
    id              TEXT PRIMARY KEY NOT NULL,
    sku             TEXT NOT NULL UNIQUE,
    name            TEXT NOT NULL,
    slug            TEXT NOT NULL UNIQUE,
    description     TEXT NOT NULL DEFAULT '',
    category        TEXT NOT NULL DEFAULT 'general',
    price_minor     INTEGER NOT NULL CHECK (price_minor >= 0),
    currency        TEXT NOT NULL DEFAULT 'THB' CHECK (currency IN ('THB', 'USD')),
    stock_qty       INTEGER NOT NULL CHECK (stock_qty >= 0),
    is_active       INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_products_category_active ON products(category, is_active);

-- 3. E-Commerce: Orders & Line Items
CREATE TABLE IF NOT EXISTS orders (
    id               TEXT PRIMARY KEY NOT NULL,
    user_id          TEXT NOT NULL REFERENCES users(id),
    status           TEXT NOT NULL CHECK (status IN ('pending_payment', 'paid', 'shipped', 'completed', 'cancelled', 'refunded')),
    total_minor      INTEGER NOT NULL CHECK (total_minor >= 0),
    currency         TEXT NOT NULL DEFAULT 'THB' CHECK (currency IN ('THB', 'USD')),
    shipping_address TEXT NOT NULL,
    tracking_code    TEXT,
    notes            TEXT,
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_orders_user_id ON orders(user_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_orders_status ON orders(status);

CREATE TABLE IF NOT EXISTS order_items (
    id               TEXT PRIMARY KEY NOT NULL,
    order_id         TEXT NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
    product_id       TEXT NOT NULL REFERENCES products(id),
    product_name     TEXT NOT NULL,
    unit_price_minor INTEGER NOT NULL CHECK (unit_price_minor >= 0),
    quantity         INTEGER NOT NULL CHECK (quantity > 0),
    line_total_minor INTEGER NOT NULL CHECK (line_total_minor >= 0)
);

CREATE INDEX IF NOT EXISTS idx_order_items_order_id ON order_items(order_id);

-- 4. Booking: Bookable Resources (rooms, courts, studios, appointments, tours)
CREATE TABLE IF NOT EXISTS bookable_resources (
    id                TEXT PRIMARY KEY NOT NULL,
    code              TEXT NOT NULL UNIQUE,
    name              TEXT NOT NULL,
    resource_type     TEXT NOT NULL,
    description       TEXT NOT NULL DEFAULT '',
    hourly_rate_minor INTEGER NOT NULL CHECK (hourly_rate_minor >= 0),
    currency          TEXT NOT NULL DEFAULT 'THB' CHECK (currency IN ('THB', 'USD')),
    capacity          INTEGER NOT NULL DEFAULT 1 CHECK (capacity > 0),
    is_active         INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_resources_type_active ON bookable_resources(resource_type, is_active);

-- 5. Booking: Bookings (with Hold TTL expiration & overlap checks)
CREATE TABLE IF NOT EXISTS bookings (
    id              TEXT PRIMARY KEY NOT NULL,
    resource_id     TEXT NOT NULL REFERENCES bookable_resources(id),
    user_id         TEXT NOT NULL REFERENCES users(id),
    start_at        TEXT NOT NULL,
    end_at          TEXT NOT NULL,
    guest_count     INTEGER NOT NULL DEFAULT 1 CHECK (guest_count > 0),
    status          TEXT NOT NULL CHECK (status IN ('held', 'confirmed', 'checked_in', 'completed', 'cancelled', 'expired')),
    total_minor     INTEGER NOT NULL CHECK (total_minor >= 0),
    currency        TEXT NOT NULL DEFAULT 'THB' CHECK (currency IN ('THB', 'USD')),
    hold_expires_at TEXT,
    notes           TEXT,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    CHECK (start_at < end_at)
);

CREATE INDEX IF NOT EXISTS idx_bookings_resource_window ON bookings(resource_id, status, start_at, end_at);
CREATE INDEX IF NOT EXISTS idx_bookings_user_id ON bookings(user_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_bookings_hold_expiry ON bookings(status, hold_expires_at);

-- 6. Unified Payments (supports BOTH E-Commerce Orders and Bookings!)
CREATE TABLE IF NOT EXISTS payments (
    id               TEXT PRIMARY KEY NOT NULL,
    user_id          TEXT NOT NULL REFERENCES users(id),
    target_type      TEXT NOT NULL CHECK (target_type IN ('order', 'booking')),
    target_id        TEXT NOT NULL,
    provider         TEXT NOT NULL CHECK (provider IN ('promptpay', 'card', 'wallet')),
    provider_ref     TEXT NOT NULL UNIQUE,
    amount_minor     INTEGER NOT NULL CHECK (amount_minor > 0),
    fee_minor        INTEGER NOT NULL DEFAULT 0 CHECK (fee_minor >= 0),
    currency         TEXT NOT NULL DEFAULT 'THB' CHECK (currency IN ('THB', 'USD')),
    status           TEXT NOT NULL CHECK (status IN ('pending', 'succeeded', 'failed', 'refunded')),
    checkout_payload TEXT NOT NULL,
    failure_reason   TEXT,
    paid_at          TEXT,
    refunded_at      TEXT,
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_payments_target ON payments(target_type, target_id);
CREATE INDEX IF NOT EXISTS idx_payments_user_id ON payments(user_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_payments_provider_ref ON payments(provider_ref);

-- 7. Idempotency Ledger (prevents duplicate orders/bookings/payments on network retries)
CREATE TABLE IF NOT EXISTS idempotency_keys (
    idempotency_key TEXT NOT NULL,
    scope           TEXT NOT NULL,
    user_id         TEXT NOT NULL,
    request_hash    TEXT NOT NULL,
    response_status INTEGER NOT NULL,
    response_body   TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    expires_at      TEXT NOT NULL,
    PRIMARY KEY (idempotency_key, scope, user_id)
);

CREATE INDEX IF NOT EXISTS idx_idempotency_expires ON idempotency_keys(expires_at);

-- 8. Webhook Event Deduplication Ledger (prevents replay attacks & double settlement)
CREATE TABLE IF NOT EXISTS webhook_events (
    event_id        TEXT PRIMARY KEY NOT NULL,
    provider        TEXT NOT NULL,
    payment_id      TEXT NOT NULL,
    event_type      TEXT NOT NULL,
    processed_at    TEXT NOT NULL
);
