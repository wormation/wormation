-- Run once in an empty PostgreSQL demo database.
BEGIN;

CREATE TABLE public.orders (
    id integer PRIMARY KEY,
    order_number text NOT NULL,
    amount_cents integer NOT NULL
);

INSERT INTO public.orders (id, order_number, amount_cents)
SELECT i, 'DEMO-' || lpad(i::text, 4, '0'), 1000 + (i * 137) % 25000
FROM generate_series(1, 250) AS i;

CREATE TABLE public.processed_orders (
    order_id integer PRIMARY KEY,
    order_number text NOT NULL,
    subtotal_cents integer NOT NULL,
    shipping_cents integer NOT NULL,
    total_cents integer NOT NULL CHECK (total_cents = subtotal_cents + shipping_cents)
);

COMMIT;
