//! CRUD genérico (reemplaza al ORM de Odoo).
//! Solo se aceptan tablas y columnas declaradas acá, y todos los valores van como parámetros.

use std::collections::{HashMap, HashSet};

use rust_decimal::Decimal;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Postgres, QueryBuilder, Row};

use crate::{
    error::AppError,
    services::{bna, tariff},
};

type JsonMap = Map<String, Value>;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Char,
    Text,
    Int,
    Float,
    Date,
    Bool,
    /// (tabla relacionada, modelo del frontend)
    Ref(&'static str, &'static str),
    Sel(&'static [(&'static str, &'static str)]),
}

pub struct Col {
    name: &'static str,
    label: &'static str,
    kind: Kind,
    required: bool,
    /// false: se puede leer y filtrar, pero no escribir desde el frontend.
    editable: bool,
}

const fn col(name: &'static str, label: &'static str, kind: Kind) -> Col {
    Col { name, label, kind, required: false, editable: true }
}
const fn req(name: &'static str, label: &'static str, kind: Kind) -> Col {
    Col { name, label, kind, required: true, editable: true }
}
const fn ro(name: &'static str, label: &'static str, kind: Kind) -> Col {
    Col { name, label, kind, required: false, editable: false }
}

const BOOKING: Kind = Kind::Ref("bookings", "tourism.booking");
const AGENCY: Kind = Kind::Ref("agencies", "res.partner");
const GROUP: Kind = Kind::Ref("groups", "tourism.group");
const SEASON: Kind = Kind::Ref("seasons", "tourism.season");
const STYPE: Kind = Kind::Ref("service_types", "tourism.service.type");
const LOCATION: Kind = Kind::Ref("locations", "tourism.location");
const ROUTE: Kind = Kind::Ref("routes", "tourism.route");
const EMPLOYEE: Kind = Kind::Ref("employees", "hr.employee");
const VEHICLE: Kind = Kind::Ref("vehicles", "fleet.vehicle");

const CURRENCIES: Kind = Kind::Sel(&[("USD", "USD"), ("ARS", "ARS")]);
const ROLES: Kind = Kind::Sel(&[("driver", "Chofer"), ("guide", "Guía")]);
const LOC_TYPES: Kind = Kind::Sel(&[
    ("hotel", "Hotel"), ("airport", "Aeropuerto"), ("dock", "Muelle"),
    ("park", "Parque"), ("school", "Colegio"), ("other", "Otro"),
]);
const CATEGORIES: Kind = Kind::Sel(&[("transfer", "Traslado"), ("excursion", "Excursión"), ("other", "Otro")]);

static BOOKINGS: &[Col] = &[
    req("code", "Código", Kind::Char),
    col("agency_id", "Agencia", AGENCY),
    col("group_id", "Grupo", GROUP),
    col("season_id", "Temporada", SEASON),
    col("booking_date", "Fecha de reserva", Kind::Date),
    col("notes", "Notas", Kind::Text),
    ro("state", "Estado", Kind::Char),
    ro("active", "Activo", Kind::Bool),
];

static SERVICES: &[Col] = &[
    req("booking_id", "Reserva", BOOKING),
    req("service_date", "Fecha", Kind::Date),
    req("service_time", "Hora (ej. 8.5 = 08:30)", Kind::Float),
    req("service_type_id", "Tipo de servicio", STYPE),
    req("origin_id", "Origen", LOCATION),
    col("destination_id", "Destino", LOCATION),
    col("route_id", "Ruta", ROUTE),
    col("flight", "Vuelo", Kind::Char),
    col("passenger_count", "Pasajeros", Kind::Int),
    col("driver_id", "Chofer", EMPLOYEE),
    col("guide_id", "Guía", EMPLOYEE),
    col("vehicle_id", "Vehículo", VEHICLE),
    col("amount", "Importe", Kind::Float),
    col("currency", "Moneda", CURRENCIES),
    col("notes", "Notas", Kind::Text),
    ro("distance_km", "Distancia (km)", Kind::Float),
    ro("state", "Estado", Kind::Char),
    ro("is_imported", "Importado", Kind::Bool),
    ro("source_vehicle", "Vehículo (Excel)", Kind::Char),
    ro("converted_amount", "Importe convertido", Kind::Float),
    ro("target_currency", "Moneda destino", Kind::Char),
];

static TARIFFS: &[Col] = &[
    req("driver_id", "Chofer", EMPLOYEE),
    col("service_type_id", "Tipo de servicio", STYPE),
    col("from_km", "Desde (km)", Kind::Float),
    col("to_km", "Hasta (km, 0 = sin límite)", Kind::Float),
    col("base_amount", "Importe base", Kind::Float),
    col("per_km_amount", "Por km", Kind::Float),
    col("per_passenger_amount", "Por pasajero", Kind::Float),
    col("currency", "Moneda", CURRENCIES),
    col("active", "Activo", Kind::Bool),
];

static ROUTES: &[Col] = &[
    req("origin_id", "Origen", LOCATION),
    req("destination_id", "Destino", LOCATION),
    col("distance_km", "Distancia (km)", Kind::Float),
    col("estimated_duration", "Duración (h)", Kind::Float),
    col("active", "Activo", Kind::Bool),
];

static LOCATIONS: &[Col] = &[
    req("name", "Nombre", Kind::Char),
    col("loc_type", "Tipo", LOC_TYPES),
    col("zone", "Zona", Kind::Char),
    col("address", "Dirección", Kind::Char),
    col("active", "Activo", Kind::Bool),
];

static SEASONS: &[Col] = &[
    req("name", "Nombre", Kind::Char),
    col("date_from", "Desde", Kind::Date),
    col("date_to", "Hasta", Kind::Date),
    col("active", "Activo", Kind::Bool),
];

static GROUPS: &[Col] = &[
    req("name", "Nombre", Kind::Char),
    col("agency_id", "Agencia", AGENCY),
    col("passenger_count", "Pasajeros", Kind::Int),
    col("leader", "Responsable", Kind::Char),
    col("notes", "Notas", Kind::Text),
    col("active", "Activo", Kind::Bool),
];

static SERVICE_TYPES: &[Col] = &[
    req("code", "Código", Kind::Char),
    req("name", "Nombre", Kind::Char),
    col("category", "Categoría", CATEGORIES),
    col("estimated_duration", "Duración (h)", Kind::Float),
    col("color", "Color", Kind::Int),
    col("active", "Activo", Kind::Bool),
];

static EMPLOYEES: &[Col] = &[
    req("name", "Nombre", Kind::Char),
    req("job_role", "Puesto", ROLES),
    col("mobile_phone", "Celular", Kind::Char),
    col("work_email", "Email", Kind::Char),
    col("active", "Activo", Kind::Bool),
];

static VEHICLES: &[Col] = &[
    req("license_plate", "Patente", Kind::Char),
    col("model_name", "Modelo", Kind::Char),
    col("vin_sn", "Chasis (VIN)", Kind::Char),
    col("capacity", "Capacidad", Kind::Int),
    col("active", "Activo", Kind::Bool),
];

static AGENCIES: &[Col] = &[
    req("name", "Nombre", Kind::Char),
    col("phone", "Teléfono", Kind::Char),
    col("email", "Email", Kind::Char),
    col("active", "Activo", Kind::Bool),
];

static CURRENCY_RATES: &[Col] = &[
    req("rate_date", "Fecha", Kind::Date),
    req("usd_to_ars", "Pesos por USD", Kind::Float),
    col("source", "Fuente", Kind::Char),
];

pub fn table_for(model: &str) -> Option<(&'static str, &'static [Col])> {
    Some(match model {
        "tourism.booking" => ("bookings", BOOKINGS),
        "tourism.service" => ("services", SERVICES),
        "tourism.driver.tariff" => ("driver_tariffs", TARIFFS),
        "tourism.route" => ("routes", ROUTES),
        "tourism.location" => ("locations", LOCATIONS),
        "tourism.season" => ("seasons", SEASONS),
        "tourism.group" => ("groups", GROUPS),
        "tourism.service.type" => ("service_types", SERVICE_TYPES),
        "hr.employee" => ("employees", EMPLOYEES),
        "fleet.vehicle" => ("vehicles", VEHICLES),
        "res.partner" => ("agencies", AGENCIES),
        "res.currency.rate" => ("currency_rates", CURRENCY_RATES),
        _ => return None,
    })
}

/// Nombres cortos que usa el frontend para algunas columnas.
fn column_name<'a>(table: &str, field: &'a str) -> &'a str {
    match (table, field) {
        ("services", "date") => "service_date",
        ("services", "time") => "service_time",
        _ => field,
    }
}

fn front_name(table: &str, column: &'static str) -> &'static str {
    match (table, column) {
        ("services", "service_date") => "date",
        ("services", "service_time") => "time",
        _ => column,
    }
}

fn sql_type(kind: Kind) -> &'static str {
    match kind {
        Kind::Int | Kind::Ref(..) => "int4",
        Kind::Float => "numeric",
        Kind::Date => "date",
        Kind::Bool => "bool",
        _ => "text",
    }
}

/// Convierte un valor JSON a texto para enlazarlo. `None` significa "vacío".
fn text_value(kind: Kind, v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::Bool(false) if kind != Kind::Bool => None,
        Value::String(s) if s.trim().is_empty() => None,
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => a.first().and_then(|x| text_value(kind, x)),
        Value::Object(_) => None,
        other => Some(other.to_string()),
    }
}

fn push_value(qb: &mut QueryBuilder<'_, Postgres>, kind: Kind, value: Option<String>) {
    qb.push("CAST(");
    qb.push_bind(value);
    qb.push("::text AS ");
    qb.push(sql_type(kind));
    qb.push(")");
}

fn db_error(e: sqlx::Error) -> AppError {
    let code = e.as_database_error().and_then(|d| d.code()).map(|c| c.into_owned());
    let msg = match code.as_deref() {
        Some("23505") => "Ya existe un registro con esos datos.",
        Some("23503") => "No se puede: el registro está relacionado con otros datos.",
        Some("23502") => "Falta completar un campo obligatorio.",
        Some("23514") => "Algún valor no está permitido (revisá rangos, fechas y que origen y destino sean distintos).",
        Some(c) if c.starts_with("22") => "Formato de dato inválido (revisá números y fechas).",
        _ => return AppError::Database(e),
    };
    AppError::Validation(msg.into())
}

// ---------------------------------------------------------------- metadatos

pub fn fields_get(table: &str, cols: &[Col], wanted: &[String]) -> Value {
    let mut out = JsonMap::new();
    let names: Vec<String> = if wanted.is_empty() {
        cols.iter().filter(|c| c.editable).map(|c| front_name(table, c.name).to_string()).collect()
    } else {
        wanted.to_vec()
    };
    for name in names {
        let Some(c) = cols.iter().find(|c| c.name == column_name(table, &name)) else {
            continue;
        };
        if !c.editable {
            continue;
        }
        let mut meta = json!({ "string": c.label, "required": c.required });
        let kind = match c.kind {
            Kind::Char => "char",
            Kind::Text => "text",
            Kind::Int => "integer",
            Kind::Float => "float",
            Kind::Date => "date",
            Kind::Bool => "boolean",
            Kind::Ref(_, model) => {
                meta["relation"] = json!(model);
                if c.name == "driver_id" {
                    meta["domain"] = json!([["job_role", "=", "driver"]]);
                } else if c.name == "guide_id" {
                    meta["domain"] = json!([["job_role", "=", "guide"]]);
                }
                "many2one"
            }
            Kind::Sel(options) => {
                meta["selection"] = json!(options.iter().map(|(k, l)| json!([k, l])).collect::<Vec<_>>());
                "selection"
            }
        };
        meta["type"] = json!(kind);
        out.insert(name, meta);
    }
    Value::Object(out)
}

pub fn default_get(table: &str, cols: &[Col]) -> Value {
    let mut out = JsonMap::new();
    let today = chrono::Local::now().date_naive().to_string();
    for c in cols.iter().filter(|c| c.editable) {
        let value = match (table, c.name) {
            (_, "active") => json!(true),
            (_, "booking_date" | "service_date" | "rate_date") => json!(today),
            (_, "service_time") => json!(8),
            (_, "passenger_count") => json!(0),
            (_, "capacity") => json!(4),
            ("services", "currency") => json!("USD"),
            ("driver_tariffs", "currency") => json!("ARS"),
            (_, "loc_type") => json!("hotel"),
            (_, "category") => json!("transfer"),
            (_, "estimated_duration") => json!(1),
            _ => continue,
        };
        out.insert(front_name(table, c.name).into(), value);
    }
    Value::Object(out)
}

// ---------------------------------------------------------------- lectura

fn push_where(
    qb: &mut QueryBuilder<'_, Postgres>,
    table: &str,
    cols: &[Col],
    domain: &[Value],
) -> Result<(), AppError> {
    qb.push(" WHERE TRUE");
    for cond in domain {
        let bad = || AppError::Validation(format!("Filtro no soportado: {cond}"));
        let parts = cond.as_array().filter(|a| a.len() == 3).ok_or_else(bad)?;
        let field = column_name(table, parts[0].as_str().ok_or_else(bad)?);
        let op = parts[1].as_str().ok_or_else(bad)?;
        let value = &parts[2];
        let (name, kind) = if field == "id" {
            ("id", Kind::Int)
        } else {
            let c = cols.iter().find(|c| c.name == field).ok_or_else(bad)?;
            (c.name, c.kind)
        };

        qb.push(" AND ");
        match op {
            "in" => {
                let items = value.as_array().ok_or_else(bad)?;
                if items.is_empty() {
                    qb.push("FALSE");
                    continue;
                }
                qb.push(name);
                qb.push(" IN (");
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        qb.push(", ");
                    }
                    push_value(qb, kind, text_value(kind, item));
                }
                qb.push(")");
            }
            "ilike" | "like" => {
                qb.push(name);
                qb.push("::text ILIKE ");
                qb.push_bind(format!("%{}%", value.as_str().unwrap_or("")));
            }
            "=" | "!=" | "<>" | ">" | ">=" | "<" | "<=" => match text_value(kind, value) {
                None => {
                    qb.push(name);
                    qb.push(if op == "=" { " IS NULL" } else { " IS NOT NULL" });
                }
                some => {
                    qb.push(name);
                    qb.push(format!(" {op} "));
                    push_value(qb, kind, some);
                }
            },
            _ => return Err(bad()),
        }
    }
    Ok(())
}

pub async fn count(pool: &PgPool, table: &str, cols: &[Col], domain: &[Value]) -> Result<i64, AppError> {
    let mut qb = QueryBuilder::<Postgres>::new(format!("SELECT COUNT(*) FROM {table}"));
    push_where(&mut qb, table, cols, domain)?;
    qb.build_query_scalar::<i64>().fetch_one(pool).await.map_err(db_error)
}

fn order_clause(table: &str, cols: &[Col], order: Option<&str>) -> String {
    let parts: Vec<String> = order
        .unwrap_or("")
        .split(',')
        .filter_map(|p| {
            let mut words = p.split_whitespace();
            let field = column_name(table, words.next()?);
            let dir = match words.next() {
                Some(d) if d.eq_ignore_ascii_case("desc") => "DESC",
                _ => "ASC",
            };
            let name = if field == "id" { "id" } else { cols.iter().find(|c| c.name == field)?.name };
            Some(format!("{name} {dir}"))
        })
        .collect();
    if parts.is_empty() {
        "id DESC".into()
    } else {
        parts.join(", ")
    }
}

fn label_sql(table: &str) -> &'static str {
    match table {
        "bookings" => "SELECT id, code::text FROM bookings WHERE id = ANY($1)",
        "vehicles" => "SELECT id, license_plate::text FROM vehicles WHERE id = ANY($1)",
        "agencies" => "SELECT id, name::text FROM agencies WHERE id = ANY($1)",
        "groups" => "SELECT id, name::text FROM groups WHERE id = ANY($1)",
        "seasons" => "SELECT id, name::text FROM seasons WHERE id = ANY($1)",
        "service_types" => "SELECT id, name::text FROM service_types WHERE id = ANY($1)",
        "locations" => "SELECT id, name::text FROM locations WHERE id = ANY($1)",
        "employees" => "SELECT id, name::text FROM employees WHERE id = ANY($1)",
        _ => "SELECT r.id, o.name || ' → ' || d.name FROM routes r \
              JOIN locations o ON o.id = r.origin_id JOIN locations d ON d.id = r.destination_id \
              WHERE r.id = ANY($1)",
    }
}

pub async fn search_read(
    pool: &PgPool,
    table: &str,
    cols: &[Col],
    domain: &[Value],
    limit: i64,
    order: Option<&str>,
) -> Result<Vec<JsonMap>, AppError> {
    let mut qb = QueryBuilder::<Postgres>::new(format!("SELECT row_to_json(t) FROM (SELECT * FROM {table}"));
    push_where(&mut qb, table, cols, domain)?;
    qb.push(format!(" ORDER BY {}", order_clause(table, cols, order)));
    qb.push(" LIMIT ");
    qb.push_bind(limit.clamp(1, 1000));
    qb.push(") t");

    let mut records: Vec<JsonMap> = qb
        .build()
        .fetch_all(pool)
        .await
        .map_err(db_error)?
        .into_iter()
        .filter_map(|r| r.get::<Value, _>(0).as_object().cloned())
        .collect();

    // Relaciones: una sola consulta por columna, devueltas como [id, nombre].
    for c in cols {
        let Kind::Ref(ref_table, _) = c.kind else { continue };
        let ids: Vec<i32> = records
            .iter()
            .filter_map(|r| r.get(c.name).and_then(Value::as_i64))
            .map(|n| n as i32)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let labels: HashMap<i64, String> = sqlx::query(label_sql(ref_table))
            .bind(&ids)
            .fetch_all(pool)
            .await?
            .into_iter()
            .map(|r| (r.get::<i32, _>(0) as i64, r.get::<String, _>(1)))
            .collect();
        for record in &mut records {
            let value = match record.get(c.name).and_then(Value::as_i64) {
                Some(id) => json!([id, labels.get(&id).cloned().unwrap_or_default()]),
                None => json!(false),
            };
            record.insert(c.name.into(), value);
        }
    }

    for record in &mut records {
        let id = record.get("id").and_then(Value::as_i64).unwrap_or(0);
        let text = |key: &str| record.get(key).and_then(Value::as_str).map(String::from);
        let pair = |key: &str| {
            record.get(key).and_then(|v| v.get(1)).and_then(Value::as_str).map(String::from)
        };
        let label = match table {
            "services" => Some(format!("#{id} · {}", pair("service_type_id").unwrap_or_default())),
            "routes" => Some(format!(
                "{} → {}",
                pair("origin_id").unwrap_or_default(),
                pair("destination_id").unwrap_or_default()
            )),
            "driver_tariffs" => Some(format!("Tarifa #{id} · {}", pair("driver_id").unwrap_or_default())),
            "bookings" => text("code"),
            "vehicles" => text("license_plate"),
            "currency_rates" => text("rate_date"),
            _ => text("name"),
        }
        .unwrap_or_else(|| format!("#{id}"));
        record.insert("display_name".into(), json!(label));
        if table == "services" {
            for (column, alias) in [("service_date", "date"), ("service_time", "time")] {
                if let Some(v) = record.get(column).cloned() {
                    record.insert(alias.into(), v);
                }
            }
        }
    }
    Ok(records)
}

// ---------------------------------------------------------------- escritura

fn writable<'a>(
    table: &str,
    cols: &'a [Col],
    payload: &JsonMap,
) -> Result<Vec<(&'a Col, Option<String>)>, AppError> {
    payload
        .iter()
        .map(|(field, v)| {
            let name = column_name(table, field);
            let c = cols
                .iter()
                .find(|c| c.name == name && c.editable)
                .ok_or_else(|| AppError::Validation(format!("Campo no permitido: {field}")))?;
            let value = text_value(c.kind, v);
            if c.required && value.is_none() {
                return Err(AppError::Validation(format!("Completá el campo «{}».", c.label)));
            }
            Ok((c, value))
        })
        .collect()
}

pub async fn create(
    pool: &PgPool,
    table: &str,
    cols: &[Col],
    payload: &JsonMap,
    user_id: i32,
) -> Result<i32, AppError> {
    let values = writable(table, cols, payload)?;
    for c in cols.iter().filter(|c| c.required) {
        // La fecha y la hora de un servicio tienen valor por defecto en la base.
        if !matches!(c.name, "service_date" | "service_time" | "rate_date")
            && !values.iter().any(|(v, _)| v.name == c.name)
        {
            return Err(AppError::Validation(format!("Completá el campo «{}».", c.label)));
        }
    }
    // Lo vacío se omite para que la base aplique sus valores por defecto.
    let values: Vec<_> = values.into_iter().filter(|(_, v)| v.is_some()).collect();

    let mut names: Vec<&str> = values.iter().map(|(c, _)| c.name).collect();
    if table == "services" {
        names.extend(["start_datetime", "end_datetime"]);
    }
    if table == "bookings" {
        names.push("responsible_id");
    }

    let mut qb = QueryBuilder::<Postgres>::new(format!(
        "INSERT INTO {table} ({}) VALUES (",
        names.join(", ")
    ));
    for (i, (c, v)) in values.into_iter().enumerate() {
        if i > 0 {
            qb.push(", ");
        }
        push_value(&mut qb, c.kind, v);
    }
    if table == "services" {
        // Provisorios: finalize_service calcula los definitivos en la misma transacción.
        qb.push(", NOW(), NOW()");
    }
    if table == "bookings" {
        qb.push(", ");
        qb.push_bind(user_id);
    }
    qb.push(") RETURNING id");

    let mut tx = pool.begin().await?;
    let id = qb.build_query_scalar::<i32>().fetch_one(&mut *tx).await.map_err(db_error)?;
    after_write(pool, &mut tx, table, id).await?;
    tx.commit().await?;
    Ok(id)
}

pub async fn write(
    pool: &PgPool,
    table: &str,
    cols: &[Col],
    ids: &[i32],
    payload: &JsonMap,
) -> Result<(), AppError> {
    let values = writable(table, cols, payload)?;
    if values.is_empty() {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    for &id in ids {
        let mut qb = QueryBuilder::<Postgres>::new(format!("UPDATE {table} SET "));
        for (i, (c, v)) in values.iter().enumerate() {
            if i > 0 {
                qb.push(", ");
            }
            qb.push(c.name);
            qb.push(" = ");
            match v {
                Some(v) => push_value(&mut qb, c.kind, Some(v.clone())),
                None => {
                    qb.push("DEFAULT");
                }
            }
        }
        qb.push(" WHERE id = ");
        qb.push_bind(id);
        qb.build().execute(&mut *tx).await.map_err(db_error)?;
        after_write(pool, &mut tx, table, id).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub async fn unlink(pool: &PgPool, table: &str, ids: &[i32]) -> Result<(), AppError> {
    sqlx::query(&format!("DELETE FROM {table} WHERE id = ANY($1)"))
        .bind(ids)
        .execute(pool)
        .await
        .map_err(db_error)?;
    Ok(())
}

/// Reglas de negocio que antes resolvía Odoo.
async fn after_write(pool: &PgPool, conn: &mut PgConnection, table: &str, id: i32) -> Result<(), AppError> {
    match table {
        "services" => finalize_service(pool, conn, id).await,
        "driver_tariffs" => {
            let row = sqlx::query(
                "SELECT driver_id, service_type_id, from_km, to_km, active FROM driver_tariffs WHERE id = $1",
            )
            .bind(id)
            .fetch_one(&mut *conn)
            .await?;
            if row.get::<bool, _>("active") {
                tariff::validate_tariff_overlap(
                    pool,
                    Some(id),
                    row.get("driver_id"),
                    row.get("service_type_id"),
                    row.get("from_km"),
                    row.get("to_km"),
                )
                .await?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Calcula horarios, ruta, distancia y conversión, y rechaza choferes o vehículos ocupados.
async fn finalize_service(pool: &PgPool, conn: &mut PgConnection, id: i32) -> Result<(), AppError> {
    // Ruta: la elegida si coincide con origen y destino; si no, la que corresponda.
    sqlx::query(
        "UPDATE services s SET
            route_id = m.route_id,
            distance_km = COALESCE(m.distance_km, 0),
            start_datetime = s.service_date + (s.service_time * 60)::int * INTERVAL '1 minute',
            end_datetime = s.service_date + (s.service_time * 60)::int * INTERVAL '1 minute'
                + (SELECT (estimated_duration * 60)::int FROM service_types WHERE id = s.service_type_id)
                  * INTERVAL '1 minute'
         FROM (SELECT x.id, r.id AS route_id, r.distance_km
               FROM services x
               LEFT JOIN routes r ON r.origin_id = x.origin_id AND r.destination_id = x.destination_id AND r.active
               WHERE x.id = $1) m
         WHERE s.id = m.id",
    )
    .bind(id)
    .execute(&mut *conn)
    .await
    .map_err(db_error)?;

    let row = sqlx::query(
        "SELECT to_char(service_date, 'YYYY-MM-DD') AS day,
                to_char(start_datetime, 'YYYY-MM-DD HH24:MI:SS') AS starts,
                to_char(end_datetime, 'YYYY-MM-DD HH24:MI:SS') AS ends,
                service_time, driver_id, vehicle_id, state, amount, currency
         FROM services WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&mut *conn)
    .await?;

    let time: Decimal = row.get("service_time");
    if time < Decimal::ZERO || time >= Decimal::from(24) {
        return Err(AppError::Validation("La hora debe estar entre 0 y 23.99.".into()));
    }
    let parse_dt = |s: String| {
        chrono::NaiveDateTime::parse_from_str(&s, "%Y-%m-%d %H:%M:%S")
            .map_err(|e| AppError::Internal(e.into()))
    };
    let day = chrono::NaiveDate::parse_from_str(&row.get::<String, _>("day"), "%Y-%m-%d")
        .map_err(|e| AppError::Internal(e.into()))?;

    let state: String = row.get("state");
    if state != "done" && state != "canceled" {
        if let Some(msg) = tariff::check_resource_overlap(
            &mut *conn,
            Some(id),
            day,
            parse_dt(row.get("starts"))?,
            parse_dt(row.get("ends"))?,
            row.get("driver_id"),
            row.get("vehicle_id"),
        )
        .await?
        {
            return Err(AppError::Validation(msg));
        }
    }

    let amount: Decimal = row.get("amount");
    let currency: String = row.get("currency");
    let target = if currency == "USD" { "ARS" } else { "USD" };
    sqlx::query(
        "UPDATE services SET target_currency = $2, converted = FALSE, converted_amount = 0,
                used_rate = 0, rate_date = NULL, rate_source = NULL WHERE id = $1",
    )
    .bind(id)
    .bind(target)
    .execute(&mut *conn)
    .await?;

    if amount > Decimal::ZERO {
        // Sin cotización para esa fecha el servicio se guarda igual, sin convertir.
        match bna::convert_amount(pool, amount, &currency, target, Some(day)).await {
            Ok((converted, rate, rate_date, source)) => {
                sqlx::query(
                    "UPDATE services SET converted_amount = $2, used_rate = $3,
                            rate_date = $4::date, rate_source = $5, converted = TRUE WHERE id = $1",
                )
                .bind(id)
                .bind(converted)
                .bind(rate)
                .bind(rate_date.to_string())
                .bind(source)
                .execute(&mut *conn)
                .await?;
            }
            Err(AppError::Validation(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
