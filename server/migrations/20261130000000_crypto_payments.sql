ALTER TABLE crypto_orders ADD COLUMN payment_id TEXT;

CREATE INDEX idx_crypto_orders_payment ON crypto_orders (payment_id);
