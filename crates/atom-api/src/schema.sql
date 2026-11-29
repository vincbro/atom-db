-- route_hash is the u64 route hash of the customer, stored bit for bit as a
-- signed bigint, on every row, so a hash range is an indexed range of one column.
-- Times are unix milliseconds.

CREATE TABLE customers (
    id         BIGINT PRIMARY KEY,
    name       TEXT   NOT NULL,
    route_hash BIGINT NOT NULL
);
CREATE INDEX customers_route_hash ON customers (route_hash);

CREATE TABLE vehicles (
    id          BIGINT NOT NULL,
    customer_id BIGINT NOT NULL,
    plate       TEXT   NOT NULL,
    route_hash  BIGINT NOT NULL,
    PRIMARY KEY (customer_id, id)
);
CREATE INDEX vehicles_route_hash ON vehicles (route_hash);

CREATE SEQUENCE parking_session_ids;
CREATE TABLE parking_sessions (
    id          BIGINT NOT NULL DEFAULT nextval('parking_session_ids'),
    customer_id BIGINT NOT NULL,
    vehicle_id  BIGINT NOT NULL,
    started_ms  BIGINT NOT NULL,
    ended_ms    BIGINT,
    route_hash  BIGINT NOT NULL,
    PRIMARY KEY (customer_id, id)
);
CREATE INDEX parking_sessions_route_hash ON parking_sessions (route_hash);
