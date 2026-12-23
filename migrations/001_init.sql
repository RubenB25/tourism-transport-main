CREATE TABLE IF NOT EXISTS users (
    id SERIAL PRIMARY KEY,
    username VARCHAR(80) UNIQUE NOT NULL,
    full_name VARCHAR(150) NOT NULL,
    email VARCHAR(150),
    password_hash TEXT NOT NULL,
    role VARCHAR(30) NOT NULL DEFAULT 'operator',
    active BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

INSERT INTO users (username, full_name, email, password_hash, role)
VALUES (
    'admin',
    'Administrador',
    'admin@local.com',
    '$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$8x5V1qZ7+Q8Z9x2L4m6N8p0R2t4V6x8Z0b2D4f6H8j0',
    'admin'
) ON CONFLICT (username) DO NOTHING;

CREATE TABLE IF NOT EXISTS currency_rates (
    id SERIAL PRIMARY KEY,
    rate_date DATE NOT NULL UNIQUE,
    usd_to_ars NUMERIC(16, 4) NOT NULL CHECK (usd_to_ars > 0),
    source VARCHAR(50) NOT NULL DEFAULT 'manual',
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

INSERT INTO currency_rates (rate_date, usd_to_ars, source)
VALUES (CURRENT_DATE, 1500.0000, 'manual')
ON CONFLICT (rate_date) DO NOTHING;

CREATE TABLE IF NOT EXISTS agencies (
    id SERIAL PRIMARY KEY,
    name VARCHAR(150) NOT NULL UNIQUE,
    phone VARCHAR(80),
    email VARCHAR(150),
    active BOOLEAN NOT NULL DEFAULT TRUE
);

CREATE TABLE IF NOT EXISTS employees (
    id SERIAL PRIMARY KEY,
    name VARCHAR(150) NOT NULL,
    job_role VARCHAR(20) NOT NULL CHECK (job_role IN ('driver', 'guide')),
    mobile_phone VARCHAR(80),
    work_email VARCHAR(150),
    active BOOLEAN NOT NULL DEFAULT TRUE
);

CREATE TABLE IF NOT EXISTS vehicles (
    id SERIAL PRIMARY KEY,
    license_plate VARCHAR(40) NOT NULL UNIQUE,
    model_name VARCHAR(120) NOT NULL DEFAULT '',
    vin_sn VARCHAR(80),
    capacity INT NOT NULL DEFAULT 4,
    active BOOLEAN NOT NULL DEFAULT TRUE
);

CREATE TABLE IF NOT EXISTS locations (
    id SERIAL PRIMARY KEY,
    name VARCHAR(150) NOT NULL UNIQUE,
    loc_type VARCHAR(30) NOT NULL DEFAULT 'hotel'
        CHECK (loc_type IN ('hotel', 'airport', 'dock', 'park', 'school', 'other')),
    zone VARCHAR(100),
    address VARCHAR(200),
    active BOOLEAN NOT NULL DEFAULT TRUE
);

INSERT INTO locations (name, loc_type, zone) VALUES
    ('Mallet', 'hotel', 'Ushuaia'),
    ('Altos Ushuaia', 'hotel', 'Ushuaia'),
    ('Colegio los Andes', 'school', 'Ushuaia'),
    ('Hotel Acebos - Casimiro', 'hotel', 'Ushuaia'),
    ('Arakur', 'hotel', 'Ushuaia'),
    ('Hotel Canal de Beagle', 'hotel', 'Ushuaia'),
    ('Muelle', 'dock', 'Ushuaia'),
    ('Parque Nacional', 'park', 'Ushuaia'),
    ('Aeropuerto', 'airport', 'Ushuaia'),
    ('Sin especificar (Excel)', 'other', 'Ushuaia')
ON CONFLICT (name) DO NOTHING;

CREATE TABLE IF NOT EXISTS routes (
    id SERIAL PRIMARY KEY,
    origin_id INT NOT NULL REFERENCES locations(id) ON DELETE RESTRICT,
    destination_id INT NOT NULL REFERENCES locations(id) ON DELETE RESTRICT,
    distance_km NUMERIC(10, 2) NOT NULL DEFAULT 0 CHECK (distance_km >= 0),
    estimated_duration NUMERIC(5, 2) NOT NULL DEFAULT 1.0 CHECK (estimated_duration >= 0),
    active BOOLEAN NOT NULL DEFAULT TRUE,
    CONSTRAINT routes_diff_points CHECK (origin_id <> destination_id),
    CONSTRAINT routes_unique_pair UNIQUE (origin_id, destination_id)
);

INSERT INTO routes (origin_id, destination_id, distance_km)
SELECT o.id, d.id, v.km
FROM (VALUES
    ('Aeropuerto', 'Mallet', 5.0),
    ('Aeropuerto', 'Altos Ushuaia', 6.0),
    ('Aeropuerto', 'Arakur', 8.0),
    ('Aeropuerto', 'Hotel Canal de Beagle', 9.0),
    ('Mallet', 'Colegio los Andes', 3.0),
    ('Hotel Acebos - Casimiro', 'Muelle', 7.0),
    ('Muelle', 'Parque Nacional', 20.0)
) AS v(orig, dest, km)
JOIN locations o ON o.name = v.orig
JOIN locations d ON d.name = v.dest
ON CONFLICT (origin_id, destination_id) DO NOTHING;

CREATE TABLE IF NOT EXISTS service_types (
    id SERIAL PRIMARY KEY,
    code VARCHAR(30) NOT NULL UNIQUE,
    name VARCHAR(120) NOT NULL,
    category VARCHAR(30) NOT NULL DEFAULT 'transfer'
        CHECK (category IN ('transfer', 'excursion', 'other')),
    estimated_duration NUMERIC(5, 2) NOT NULL DEFAULT 1.0,
    color INT NOT NULL DEFAULT 0,
    active BOOLEAN NOT NULL DEFAULT TRUE
);

INSERT INTO service_types (code, name, category, estimated_duration, color) VALUES
    ('TRF IN', 'Transfer IN', 'transfer', 1.0, 10),
    ('TRF OUT', 'Transfer OUT', 'transfer', 1.0, 11),
    ('LAGO AM', 'Lago AM', 'excursion', 4.0, 2),
    ('PQUE AM', 'Parque AM', 'excursion', 4.0, 3),
    ('PQUE PM', 'Parque PM', 'excursion', 4.0, 4),
    ('MUELL W', 'Muelle W', 'transfer', 1.5, 5),
    ('OTRO', 'Other', 'other', 1.0, 0),
    ('CITY', 'City Tour', 'excursion', 2.0, 6),
    ('LAGO PM', 'Lago PM', 'excursion', 4.0, 7),
    ('PTO IN', 'Puerto IN', 'transfer', 1.5, 8),
    ('RESTO I/V', 'Restaurante I/V', 'transfer', 1.5, 9),
    ('RESTO IDA', 'Restaurante IDA', 'transfer', 1.0, 12)
ON CONFLICT (code) DO NOTHING;

CREATE TABLE IF NOT EXISTS seasons (
    id SERIAL PRIMARY KEY,
    name VARCHAR(120) NOT NULL UNIQUE,
    date_from DATE,
    date_to DATE,
    active BOOLEAN NOT NULL DEFAULT TRUE,
    CONSTRAINT seasons_valid_dates CHECK (date_to IS NULL OR date_from IS NULL OR date_to >= date_from)
);

CREATE TABLE IF NOT EXISTS groups (
    id SERIAL PRIMARY KEY,
    name VARCHAR(150) NOT NULL,
    agency_id INT REFERENCES agencies(id) ON DELETE SET NULL,
    passenger_count INT NOT NULL DEFAULT 0,
    leader VARCHAR(150),
    notes TEXT,
    active BOOLEAN NOT NULL DEFAULT TRUE
);

CREATE TABLE IF NOT EXISTS driver_tariffs (
    id SERIAL PRIMARY KEY,
    driver_id INT NOT NULL REFERENCES employees(id) ON DELETE CASCADE,
    service_type_id INT REFERENCES service_types(id) ON DELETE SET NULL,
    from_km NUMERIC(10, 2) NOT NULL DEFAULT 0 CHECK (from_km >= 0),
    to_km NUMERIC(10, 2) NOT NULL DEFAULT 0 CHECK (to_km >= 0),
    base_amount NUMERIC(16, 2) NOT NULL DEFAULT 0 CHECK (base_amount >= 0),
    per_km_amount NUMERIC(16, 2) NOT NULL DEFAULT 0 CHECK (per_km_amount >= 0),
    per_passenger_amount NUMERIC(16, 2) NOT NULL DEFAULT 0 CHECK (per_passenger_amount >= 0),
    currency VARCHAR(3) NOT NULL DEFAULT 'ARS' CHECK (currency IN ('ARS', 'USD')),
    active BOOLEAN NOT NULL DEFAULT TRUE,
    CONSTRAINT tariff_valid_range CHECK (to_km = 0 OR to_km > from_km)
);

CREATE TABLE IF NOT EXISTS bookings (
    id SERIAL PRIMARY KEY,
    code VARCHAR(80) NOT NULL UNIQUE,
    agency_id INT REFERENCES agencies(id) ON DELETE SET NULL,
    group_id INT REFERENCES groups(id) ON DELETE SET NULL,
    season_id INT REFERENCES seasons(id) ON DELETE SET NULL,
    booking_date DATE NOT NULL DEFAULT CURRENT_DATE,
    responsible_id INT REFERENCES users(id) ON DELETE SET NULL,
    state VARCHAR(20) NOT NULL DEFAULT 'draft'
        CHECK (state IN ('draft', 'confirmed', 'in_progress', 'done', 'canceled')),
    notes TEXT,
    active BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

INSERT INTO bookings (code, notes, state)
VALUES (
    'EXCEL-IMPORT',
    'Reserva contenedora de los servicios importados del Excel de la operadora.',
    'confirmed'
) ON CONFLICT (code) DO NOTHING;

CREATE TABLE IF NOT EXISTS services (
    id SERIAL PRIMARY KEY,
    booking_id INT NOT NULL REFERENCES bookings(id) ON DELETE CASCADE,
    sequence INT NOT NULL DEFAULT 10,
    service_date DATE NOT NULL DEFAULT CURRENT_DATE,
    service_time NUMERIC(6, 4) NOT NULL DEFAULT 8.0,
    start_datetime TIMESTAMP NOT NULL,
    end_datetime TIMESTAMP NOT NULL,
    service_type_id INT NOT NULL REFERENCES service_types(id) ON DELETE RESTRICT,
    origin_id INT NOT NULL REFERENCES locations(id) ON DELETE RESTRICT,
    destination_id INT REFERENCES locations(id) ON DELETE SET NULL,
    route_id INT REFERENCES routes(id) ON DELETE SET NULL,
    distance_km NUMERIC(10, 2) NOT NULL DEFAULT 0,
    flight VARCHAR(80),
    passenger_count INT NOT NULL DEFAULT 0,
    driver_id INT REFERENCES employees(id) ON DELETE SET NULL,
    guide_id INT REFERENCES employees(id) ON DELETE SET NULL,
    vehicle_id INT REFERENCES vehicles(id) ON DELETE SET NULL,
    source_vehicle VARCHAR(120),
    is_imported BOOLEAN NOT NULL DEFAULT FALSE,
    state VARCHAR(20) NOT NULL DEFAULT 'pending'
        CHECK (state IN ('pending', 'assigned', 'in_progress', 'done', 'canceled')),
    amount NUMERIC(16, 2) NOT NULL DEFAULT 0,
    currency VARCHAR(3) NOT NULL DEFAULT 'USD' CHECK (currency IN ('USD', 'ARS')),
    target_currency VARCHAR(3) NOT NULL DEFAULT 'ARS' CHECK (target_currency IN ('USD', 'ARS')),
    converted_amount NUMERIC(16, 2) NOT NULL DEFAULT 0,
    used_rate NUMERIC(16, 6) NOT NULL DEFAULT 0,
    rate_date DATE,
    rate_source VARCHAR(50),
    converted BOOLEAN NOT NULL DEFAULT FALSE,
    notes TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_services_date_state ON services(service_date, state);
CREATE INDEX IF NOT EXISTS idx_services_driver_overlap ON services(driver_id, service_date, start_datetime, end_datetime);
CREATE INDEX IF NOT EXISTS idx_services_vehicle_overlap ON services(vehicle_id, service_date, start_datetime, end_datetime);

CREATE TABLE IF NOT EXISTS notification_reads (
    id SERIAL PRIMARY KEY,
    user_id INT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    notif_key VARCHAR(120) NOT NULL,
    read_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (user_id, notif_key)
);

CREATE TABLE IF NOT EXISTS message_logs (
    id SERIAL PRIMARY KEY,
    entity_type VARCHAR(30) NOT NULL,
    entity_id INT NOT NULL,
    recipient_email VARCHAR(200) NOT NULL,
    subject VARCHAR(250) NOT NULL,
    body_html TEXT NOT NULL,
    sent_by INT REFERENCES users(id) ON DELETE SET NULL,
    sent_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS sync_datasets (
    id SERIAL PRIMARY KEY,
    code VARCHAR(50) NOT NULL UNIQUE,
    name VARCHAR(120) NOT NULL,
    target_table VARCHAR(50) NOT NULL,
    source_format VARCHAR(20) NOT NULL DEFAULT 'flat' CHECK (source_format IN ('flat', 'blocks')),
    sheet_name VARCHAR(80),
    template_file BYTEA,
    template_filename VARCHAR(200),
    key_strategy VARCHAR(20) NOT NULL DEFAULT 'id' CHECK (key_strategy IN ('id', 'fields', 'none')),
    sequence INT NOT NULL DEFAULT 10,
    active BOOLEAN NOT NULL DEFAULT TRUE
);

INSERT INTO sync_datasets (code, name, target_table, source_format, sheet_name, key_strategy, sequence) VALUES
    ('booking', 'Reservas', 'bookings', 'flat', NULL, 'id', 10),
    ('service_excel', 'Servicios del Excel (bloques)', 'services', 'blocks', '202526. ', 'fields', 15),
    ('service', 'Servicios', 'services', 'flat', NULL, 'id', 20),
    ('driver', 'Choferes', 'employees', 'flat', NULL, 'id', 30),
    ('guide', 'Guías', 'employees', 'flat', NULL, 'id', 40),
    ('vehicle', 'Vehículos', 'vehicles', 'flat', NULL, 'id', 50),
    ('route', 'Rutas', 'routes', 'flat', NULL, 'id', 60),
    ('location', 'Lugares', 'locations', 'flat', NULL, 'id', 70),
    ('agency', 'Agencias', 'agencies', 'flat', NULL, 'id', 80),
    ('group', 'Grupos', 'groups', 'flat', NULL, 'id', 90),
    ('service_type', 'Tipos de servicio', 'service_types', 'flat', NULL, 'id', 100),
    ('season', 'Temporadas', 'seasons', 'flat', NULL, 'id', 110)
ON CONFLICT (code) DO NOTHING;
