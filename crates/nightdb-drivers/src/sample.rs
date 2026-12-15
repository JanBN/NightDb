//! Demo database created on first launch so every feature can be tried immediately.
use nightdb_core::driver::DbResult;

use crate::sqlite::run_setup;

const SCHEMA: &str = "
CREATE TABLE customers (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    email TEXT,
    country TEXT NOT NULL,
    plan TEXT NOT NULL,
    mrr REAL NOT NULL,
    active BOOLEAN NOT NULL,
    created_at DATETIME NOT NULL
);
CREATE TABLE orders (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    customer_id INTEGER NOT NULL REFERENCES customers(id),
    amount REAL NOT NULL,
    status TEXT NOT NULL,
    created_at DATETIME NOT NULL
);
CREATE TABLE events (
    id INTEGER PRIMARY KEY,
    customer_id INTEGER NOT NULL REFERENCES customers(id),
    kind TEXT NOT NULL,
    severity INTEGER NOT NULL,
    duration_ms REAL,
    payload JSON,
    created_at DATETIME NOT NULL
);
CREATE INDEX orders_customer ON orders(customer_id);
CREATE INDEX events_customer ON events(customer_id, created_at);
CREATE VIEW customer_revenue AS
    SELECT c.id, c.name, c.country, COUNT(o.id) AS orders, COALESCE(SUM(o.amount), 0) AS revenue
    FROM customers c LEFT JOIN orders o ON o.customer_id = c.id
    GROUP BY c.id;
CREATE TRIGGER orders_positive BEFORE INSERT ON orders WHEN NEW.amount < 0
BEGIN
    SELECT RAISE(ABORT, 'amount must not be negative');
END;
";

const DATA: &str = "
INSERT INTO customers (name, email, country, plan, mrr, active, created_at) VALUES
('Alice Novak', 'alice@acme.sk', 'SK', 'Pro', 49.0, 1, '2026-11-10 09:15:00'),
('Bob Kovac', 'bob@startup.cz', 'CZ', 'Enterprise', 299.0, 1, '2026-12-01 14:30:00'),
('Charlie Horvath', NULL, 'SK', 'Free', 0.0, 0, '2026-10-05 08:00:00'),
('Diana Kralova', 'diana@fintech.de', 'DE', 'Pro', 49.0, 1, '2026-12-12 11:20:00'),
('Erik Szabo', 'erik@cloud.hu', 'HU', 'Team', 129.0, 1, '2026-12-14 10:05:00'),
('Eva Molnarova', '', 'SK', 'Free', 0.0, 0, '2026-09-18 16:45:00'),
('Filip Barton', 'filip@dev.cz', 'CZ', 'Enterprise', 299.0, 1, '2026-12-13 18:10:00');

INSERT INTO orders (customer_id, amount, status, created_at) VALUES
(1, 49.0, 'paid', '2026-12-01 10:00:00'),
(2, 299.0, 'paid', '2026-12-05 12:30:00'),
(4, 49.0, 'pending', '2026-12-12 11:25:00'),
(5, 129.0, 'paid', '2026-12-14 10:10:00');

WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 50000)
INSERT INTO events (id, customer_id, kind, severity, duration_ms, payload, created_at)
SELECT i,
       1 + i % 7,
       CASE i % 5 WHEN 0 THEN 'login' WHEN 1 THEN 'logout' WHEN 2 THEN 'purchase' WHEN 3 THEN 'error' ELSE 'api_call' END,
       (i * 7919) % 5,
       CASE WHEN i % 11 = 0 THEN NULL ELSE ((i * 104729) % 100000) / 100.0 END,
       '{\"request\":' || i || ',\"ok\":' || CASE WHEN i % 5 = 3 THEN 'false' ELSE 'true' END || ',\"tags\":[\"demo\",\"row\"]}',
       datetime('2026-01-01 00:00:00', '+' || (i * 601) || ' seconds')
FROM n;
";

/// Create the demo database at `path` unless a file already exists there.
pub fn ensure_sample_sqlite(path: &str) -> DbResult<()> {
    if std::path::Path::new(path).is_file() {
        return Ok(());
    }
    run_setup(path, &format!("BEGIN;{SCHEMA}{DATA}COMMIT;"))
}
