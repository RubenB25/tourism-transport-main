use calamine::{open_workbook_from_rs, Data, Reader, Xlsx};
use chrono::{Duration, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use rust_decimal::Decimal;
use rust_xlsxwriter::{Format, Workbook};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::io::Cursor;
use std::str::FromStr;

use crate::{
    error::AppError,
    services::tariff::{to_time_date, to_time_dt},
};

type ExcelRow = Vec<Data>;
type DiffList = Vec<DiffLine>;
type StringList = Vec<String>;
type ByteBuf = Vec<u8>;
type FieldDiffList = Vec<FieldDiff>;
type BlockList = Vec<VehicleBlock>;
type FieldMap = HashMap<String, usize>;
type KeyMap = HashMap<String, usize>;

const BLOCK_SERVICE_HEADERS: &[&str] = &["servicio", "<<", "todo"];
const BLOCK_FIELD_HEADERS: &[&str] = &[
    "otro", "guia", "chofer", "codigo", "nombres", "pax", "hotel", "agencia", "hora", "dia",
];
const BLOCK_MONEY_TOKENS: &[&str] = &["ar$", "u$d", "dolar", "precio", "prec", "fac", "pago"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffLine {
    pub row: usize,
    pub key: String,
    pub record_id: Option<i32>,
    pub record_name: Option<String>,
    pub status: String,
    pub changes: FieldDiffList,
    pub payload: Value,
    pub message: String,
    pub apply: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldDiff {
    pub field: String,
    pub label: String,
    pub old: String,
    pub new: String,
}

#[derive(Debug, Serialize)]
pub struct PreviewSummary {
    pub dataset_code: String,
    pub rows: usize,
    pub changed: usize,
    pub new: usize,
    pub conflict: usize,
    pub invalid: usize,
    pub skipped: usize,
    pub lines: DiffList,
}

#[derive(Debug, Clone)]
struct VehicleBlock {
    vehicle: String,
    time_col: usize,
    service_col: usize,
    fields: FieldMap,
}

fn cell_text(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => s.trim().to_string(),
        Data::Float(f) => {
            if f.fract() == 0.0 {
                format!("{}", *f as i64)
            } else {
                f.to_string()
            }
        }
        Data::Int(i) => i.to_string(),
        Data::Bool(b) => if *b { "Sí".into() } else { "No".into() },
        Data::DateTime(dt) => {
            if let Some(naive) = dt.as_datetime() {
                naive.date().to_string()
            } else {
                dt.to_string()
            }
        }
        Data::DateTimeIso(s) => s.chars().take(10).collect(),
        Data::DurationIso(s) => s.clone(),
        Data::Error(e) => format!("{e:?}"),
    }
}

fn header_key(raw: &str) -> String {
    raw.replace('_', " ")
        .split_whitespace()
        .map(String::from)
        .collect::<StringList>()
        .join(" ")
        .to_lowercase()
}

fn parse_excel_date(cell: &Data) -> Result<NaiveDate, String> {
    match cell {
        Data::DateTime(dt) => dt
            .as_datetime()
            .map(|d| d.date())
            .ok_or_else(|| "Fecha Excel inválida".into()),
        Data::Float(f) => {
            let base = NaiveDate::from_ymd_opt(1899, 12, 30).unwrap();
            Ok(base + Duration::days(*f as i64))
        }
        Data::Int(i) => {
            let base = NaiveDate::from_ymd_opt(1899, 12, 30).unwrap();
            Ok(base + Duration::days(*i))
        }
        _ => {
            let text = cell_text(cell);
            for fmt in ["%Y-%m-%d", "%d/%m/%Y", "%d-%m-%Y", "%d/%m/%y", "%Y/%m/%d"] {
                if let Ok(d) = NaiveDate::parse_from_str(&text, fmt) {
                    return Ok(d);
                }
            }
            Err(format!("Fecha no reconocida: «{text}»"))
        }
    }
}

fn parse_excel_time_hours(cell: &Data) -> Result<f64, String> {
    match cell {
        Data::DateTime(dt) => {
            if let Some(naive) = dt.as_datetime() {
                let t = naive.time();
                return Ok(t.hour() as f64 + t.minute() as f64 / 60.0 + t.second() as f64 / 3600.0);
            }
            let frac = dt.as_f64().fract();
            Ok(frac * 24.0)
        }
        Data::Float(f) => {
            if *f >= 0.0 && *f < 1.0 {
                Ok(*f * 24.0)
            } else {
                Ok(*f)
            }
        }
        Data::Int(i) => Ok(*i as f64),
        _ => {
            let mut text = cell_text(cell);
            if text.is_empty() {
                return Ok(0.0);
            }
            if text.contains(':') {
                let parts: Vec<&str> = text.split(':').collect();
                let h = f64::from_str(parts[0]).map_err(|_| format!("Hora inválida: {text}"))?;
                let m = parts
                    .get(1)
                    .and_then(|s| f64::from_str(s).ok())
                    .unwrap_or(0.0);
                return Ok(h + m / 60.0);
            }
            if text.contains(',') {
                text = text.replace('.', "").replace(',', ".");
            }
            f64::from_str(&text)
                .map_err(|_| format!("Número no reconocido: «{text}»"))
        }
    }
}
fn detect_block_layout(headers: &[String]) -> Result<(usize, BlockList), AppError> {
    let mut date_idx = None;
    for (i, h) in headers.iter().enumerate() {
        if header_key(h) == "dia" {
            date_idx = Some(i);
            break;
        }
    }
    let date_index = date_idx
        .ok_or_else(|| AppError::Validation("No se encontró la columna «DIA» en el Excel.".into()))?;

    let mut blocks = Vec::new();
    for (idx, raw_h) in headers.iter().enumerate() {
        let key = header_key(raw_h);
        if !BLOCK_SERVICE_HEADERS.contains(&key.as_str()) || idx == 0 {
            continue;
        }
        let vehicle = headers[idx - 1].trim().to_string();
        let vehicle_key = header_key(&vehicle);
        if vehicle.is_empty()
            || BLOCK_FIELD_HEADERS.contains(&vehicle_key.as_str())
            || BLOCK_MONEY_TOKENS.iter().any(|t| vehicle_key.contains(t))
        {
            continue;
        }

        let mut fields = HashMap::new();
        for next_idx in (idx + 1)..headers.len() {
            let next_key = header_key(&headers[next_idx]);
            if BLOCK_SERVICE_HEADERS.contains(&next_key.as_str()) && next_idx > 0 {
                let before = header_key(&headers[next_idx - 1]);
                if !before.is_empty()
                    && !BLOCK_FIELD_HEADERS.contains(&before.as_str())
                    && !BLOCK_MONEY_TOKENS.iter().any(|t| before.contains(t))
                {
                    break;
                }
            }
            if matches!(
                next_key.as_str(),
                "otro" | "guia" | "chofer" | "codigo" | "nombres" | "pax" | "hotel" | "agencia"
            ) {
                fields.insert(next_key, next_idx);
            }
        }

        blocks.push(VehicleBlock {
            vehicle,
            time_col: idx - 1,
            service_col: idx,
            fields,
        });
    }

    if blocks.is_empty() {
        return Err(AppError::Validation(
            "No se reconocieron bloques de vehículos en el Excel.".into(),
        ));
    }

    Ok((date_index, blocks))
}

fn normalize_service_alias(raw: &str) -> String {
    let upper = raw.trim().to_uppercase();
    match upper.as_str() {
        "MUELL I/V" | "MUELL IDA" => "MUELL W".to_string(),
        _ => upper,
    }
}

pub async fn preview_xlsx(
    pool: &PgPool,
    dataset_code: &str,
    file_bytes: &[u8],
    filename: &str,
    sheet_override: Option<&str>,
    allow_create: bool,
) -> Result<PreviewSummary, AppError> {
    let ds = sqlx::query!(
        r#"
        SELECT id, code, name, target_table, source_format, sheet_name, key_strategy
        FROM sync_datasets
        WHERE code = $1 AND active = TRUE
        "#,
        dataset_code
    )
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AppError::NotFound(format!("Dataset de sincronización «{dataset_code}» no existe")))?;

    let cursor = Cursor::new(file_bytes);
    let mut workbook: Xlsx<_> = open_workbook_from_rs(cursor)
        .map_err(|e| AppError::Validation(format!("No se pudo leer el Excel: {e}")))?;

    let wanted_sheet = sheet_override
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
        .or(ds.sheet_name.clone());

    let sheet_name = if let Some(ref s) = wanted_sheet {
        if !workbook.sheet_names().contains(s) {
            return Err(AppError::Validation(format!(
                "No se encontró la hoja «{}». Hojas disponibles: {}",
                s,
                workbook.sheet_names().join(", ")
            )));
        }
        s.clone()
    } else {
        workbook
            .sheet_names()
            .first()
            .cloned()
            .ok_or_else(|| AppError::Validation("El Excel no tiene hojas".into()))?
    };

    let range = workbook
        .worksheet_range(&sheet_name)
        .map_err(|e| AppError::Validation(format!("Error leyendo hoja «{sheet_name}»: {e}")))?;

    let rows: Vec<ExcelRow> = range.rows().map(|r| r.to_vec()).collect();
    let header_idx = rows
        .iter()
        .position(|r| r.iter().any(|c| !cell_text(c).is_empty()))
        .ok_or_else(|| AppError::Validation("El Excel está vacío.".into()))?;

    let headers: StringList = rows[header_idx].iter().map(cell_text).collect();
    let body = &rows[(header_idx + 1)..];

    if ds.source_format == "blocks" {
        let _ = sqlx::query!(
            "UPDATE sync_datasets SET template_file = $1, template_filename = $2 WHERE id = $3",
            file_bytes,
            filename,
            ds.id
        )
        .execute(pool)
        .await;
    }

    let mut lines = if ds.source_format == "blocks" {
        preview_blocks(pool, &headers, body, header_idx + 2).await?
    } else {
        preview_flat(pool, &ds.target_table, &headers, body, header_idx + 2).await?
    };

    let mut seen_keys: KeyMap = HashMap::new();
    for line in &mut lines {
        if line.key.is_empty() || !matches!(line.status.as_str(), "equal" | "changed" | "new") {
            continue;
        }
        if let Some(&prev_row) = seen_keys.get(&line.key) {
            line.status = "conflict".into();
            line.message = format!(
                "Clave repetida en el Excel (ya usada en la fila {prev_row}): revisá antes de aplicar."
            );
            line.apply = false;
        } else {
            seen_keys.insert(line.key.clone(), line.row);
        }
    }

    if !allow_create {
        for line in &mut lines {
            if line.status == "new" && line.message.is_empty() {
                line.status = "skipped".into();
                line.message = "Altas desactivadas: este registro no existe en el sistema.".into();
                line.apply = false;
            }
        }
    }

    Ok(PreviewSummary {
        dataset_code: ds.code,
        rows: lines.len(),
        changed: lines.iter().filter(|l| l.status == "changed").count(),
        new: lines.iter().filter(|l| l.status == "new").count(),
        conflict: lines.iter().filter(|l| l.status == "conflict").count(),
        invalid: lines.iter().filter(|l| l.status == "invalid").count(),
        skipped: lines.iter().filter(|l| l.status == "skipped").count(),
        lines,
    })
}
async fn preview_blocks(
    pool: &PgPool,
    headers: &[String],
    body: &[ExcelRow],
    start_row: usize,
) -> Result<DiffList, AppError> {
    let (date_index, blocks) = detect_block_layout(headers)?;

    let service_types = sqlx::query!("SELECT id, code, name, estimated_duration FROM service_types")
        .fetch_all(pool)
        .await?;
    let mut st_by_code = HashMap::new();
    for st in service_types {
        st_by_code.insert(
            st.code.to_uppercase(),
            (st.id, st.name, st.estimated_duration),
        );
    }

    let default_booking_id = sqlx::query_scalar!(
        "SELECT id FROM bookings WHERE code = 'EXCEL-IMPORT' LIMIT 1"
    )
    .fetch_one(pool)
    .await?;

    let default_origin_id = sqlx::query_scalar!(
        "SELECT id FROM locations WHERE name = 'Sin especificar (Excel)' LIMIT 1"
    )
    .fetch_one(pool)
    .await?;

    let mut lines = Vec::new();

    for (offset, row) in body.iter().enumerate() {
        let row_num = start_row + offset;
        let Some(date_cell) = row.get(date_index) else {
            continue;
        };
        if cell_text(date_cell).is_empty() {
            continue;
        }
        let Ok(svc_date) = parse_excel_date(date_cell) else {
            continue;
        };

        let mut last_service = String::new();

        for block in &blocks {
            let time_cell = row.get(block.time_col).unwrap_or(&Data::Empty);
            let svc_cell = row.get(block.service_col).unwrap_or(&Data::Empty);
            let mut svc_text = cell_text(svc_cell);

            if svc_text == "<<" {
                svc_text = last_service.clone();
            }
            if !svc_text.is_empty() {
                last_service = svc_text.clone();
            }
            if svc_text.is_empty() && cell_text(time_cell).is_empty() {
                continue;
            }

            let hours = match parse_excel_time_hours(time_cell) {
                Ok(h) => h,
                Err(e) => {
                    lines.push(DiffLine {
                        row: row_num,
                        key: format!("{svc_date} | {}", block.vehicle),
                        record_id: None,
                        record_name: None,
                        status: "invalid".into(),
                        changes: vec![],
                        payload: json!({}),
                        message: e,
                        apply: false,
                    });
                    continue;
                }
            };

            let primary_code = normalize_service_alias(
                svc_text.split(',').next().unwrap_or(&svc_text),
            );
            let Some(&(st_id, ref st_name, _dur)) = st_by_code.get(&primary_code) else {
                lines.push(DiffLine {
                    row: row_num,
                    key: format!("{svc_date} | {} | {svc_text}", block.vehicle),
                    record_id: None,
                    record_name: None,
                    status: "invalid".into(),
                    changes: vec![],
                    payload: json!({}),
                    message: format!("No se encontró Tipo de servicio: «{primary_code}»"),
                    apply: false,
                });
                continue;
            };

            let mut notes = vec![format!("Vehículo: {}", block.vehicle)];
            if !svc_text.is_empty() {
                notes.push(format!("Servicio Excel: {svc_text}"));
            }
            let mut flight = String::new();
            let mut pax: i32 = 0;

            for (label, &col_idx) in &block.fields {
                let text = row.get(col_idx).map(cell_text).unwrap_or_default();
                if text.is_empty() {
                    continue;
                }
                match label.as_str() {
                    "otro" => {
                        if text.contains(':') && parse_excel_time_hours(&Data::String(text.clone())).is_ok() {
                            notes.push(format!("Fin: {text}"));
                        } else {
                            flight = text;
                        }
                    }
                    "guia" => notes.push(format!("Guía: {text}")),
                    "chofer" => notes.push(format!("Chofer: {text}")),
                    "codigo" => notes.push(format!("Código: {text}")),
                    "nombres" => notes.push(format!("Grupo: {text}")),
                    "pax" => pax = f64::from_str(&text).unwrap_or(0.0) as i32,
                    "hotel" => notes.push(format!("Hotel: {text}")),
                    "agencia" => notes.push(format!("Agencia: {text}")),
                    _ => {}
                }
            }

            let notes_joined = notes.join(" | ");
            let time_dec = Decimal::from_str(&format!("{hours:.4}")).unwrap_or(Decimal::ZERO);
            let key = format!(
                "{} | {:02}:{:02} | {} | {}",
                svc_date,
                hours.trunc() as u32,
                ((hours.fract() * 60.0).round() as u32) % 60,
                primary_code,
                block.vehicle
            );

            let t_svc_date = to_time_date(svc_date);
            let existing = sqlx::query!(
                r#"
                SELECT id, flight, passenger_count, notes
                FROM services
                WHERE service_date = $1
                  AND ABS(service_time - $2) < 0.01
                  AND service_type_id = $3
                  AND COALESCE(source_vehicle, '') = $4
                LIMIT 1
                "#,
                t_svc_date,
                time_dec,
                st_id,
                block.vehicle
            )
            .fetch_optional(pool)
            .await?;

            let payload = json!({
                "booking_id": default_booking_id,
                "origin_id": default_origin_id,
                "service_date": svc_date,
                "service_time": time_dec,
                "service_type_id": st_id,
                "source_vehicle": block.vehicle,
                "flight": flight,
                "passenger_count": pax,
                "notes": notes_joined,
                "is_imported": true
            });

            if let Some(rec) = existing {
                let mut changes = Vec::new();
                let old_flight = rec.flight.unwrap_or_default();
                if old_flight != flight {
                    changes.push(FieldDiff {
                        field: "flight".into(),
                        label: "Vuelo".into(),
                        old: old_flight,
                        new: flight,
                    });
                }
                if rec.passenger_count != pax {
                    changes.push(FieldDiff {
                        field: "passenger_count".into(),
                        label: "Pasajeros".into(),
                        old: rec.passenger_count.to_string(),
                        new: pax.to_string(),
                    });
                }
                let old_notes = rec.notes.unwrap_or_default();
                if old_notes != notes_joined {
                    changes.push(FieldDiff {
                        field: "notes".into(),
                        label: "Notas".into(),
                        old: old_notes,
                        new: notes_joined,
                    });
                }

                let status = if changes.is_empty() { "equal" } else { "changed" };
                lines.push(DiffLine {
                    row: row_num,
                    key,
                    record_id: Some(rec.id),
                    record_name: Some(format!("{svc_date} {st_name}")),
                    status: status.into(),
                    changes,
                    payload,
                    message: String::new(),
                    apply: status == "changed",
                });
            } else {
                lines.push(DiffLine {
                    row: row_num,
                    key,
                    record_id: None,
                    record_name: None,
                    status: "new".into(),
                    changes: vec![
                        FieldDiff {
                            field: "service_type_id".into(),
                            label: "Tipo de servicio".into(),
                            old: "—".into(),
                            new: st_name.clone(),
                        },
                        FieldDiff {
                            field: "source_vehicle".into(),
                            label: "Vehículo (Excel)".into(),
                            old: "—".into(),
                            new: block.vehicle.clone(),
                        },
                        FieldDiff {
                            field: "passenger_count".into(),
                            label: "Pasajeros".into(),
                            old: "—".into(),
                            new: pax.to_string(),
                        },
                    ],
                    payload,
                    message: String::new(),
                    apply: true,
                });
            }
        }
    }

    Ok(lines)
}

async fn preview_flat(
    _pool: &PgPool,
    target_table: &str,
    headers: &[String],
    body: &[ExcelRow],
    start_row: usize,
) -> Result<DiffList, AppError> {
    let mut lines = Vec::new();
    for (offset, row) in body.iter().enumerate() {
        if !row.iter().any(|c| !cell_text(c).is_empty()) {
            continue;
        }
        let mut obj = serde_json::Map::new();
        for (i, h) in headers.iter().enumerate() {
            let key = header_key(h);
            if BLOCK_MONEY_TOKENS.iter().any(|t| key.contains(t)) {
                continue;
            }
            if let Some(val) = row.get(i) {
                obj.insert(h.clone(), json!(cell_text(val)));
            }
        }
        lines.push(DiffLine {
        row: start_row + offset,
key: format!("Fila {} ({})", start_row + offset, target_table),
record_id: obj.get("ID sistema").and_then(|v| v.as_str()).and_then(|s| i32::from_str(s).ok()),
record_name: None,
status: "new".into(),
changes: vec![],
payload: Value::Object(obj),
message: String::new(),
apply: true,
});
}
Ok(lines)
}
pub async fn apply_service_lines(
pool: &PgPool,
lines: &[DiffLine],
allow_create: bool,
) -> Result<(usize, StringList), AppError> {
let mut applied = 0;
let mut errors = Vec::new();
for line in lines {
if !line.apply || !matches!(line.status.as_str(), "changed" | "new") {
continue;
}
if line.status == "new" && !allow_create {
continue;
}
let p = &line.payload;
let booking_id = p["booking_id"].as_i64().unwrap_or(1) as i32;
let origin_id = p["origin_id"].as_i64().unwrap_or(1) as i32;
let st_id = p["service_type_id"].as_i64().unwrap_or(1) as i32;
let svc_date_str = p["service_date"].as_str().unwrap_or("");
let Ok(svc_date) = NaiveDate::parse_from_str(svc_date_str, "%Y-%m-%d") else {
errors.push(format!("Fila {}: fecha inválida", line.row));
continue;
};
let hours_f: f64 = p["service_time"]
.as_str()
.and_then(|s| f64::from_str(s).ok())
.or_else(|| p["service_time"].as_f64())
.unwrap_or(8.0);
let time_dec = Decimal::from_str(&format!("{hours_f:.4}")).unwrap_or(Decimal::ZERO);
let hour = (hours_f.trunc() as u32) % 24;
let min = ((hours_f.fract() * 60.0).round() as u32) % 60;
let start_dt = NaiveDateTime::new(
svc_date,
NaiveTime::from_hms_opt(hour, min, 0).unwrap(),
);
let duration = sqlx::query_scalar!("SELECT estimated_duration FROM service_types WHERE id = $1", st_id)
.fetch_optional(pool)
.await?
.and_then(|d| f64::from_str(&d.to_string()).ok())
.unwrap_or(1.0);
let end_dt = start_dt + Duration::minutes((duration * 60.0) as i64);
let source_vehicle = p["source_vehicle"].as_str().unwrap_or("");
let flight = p["flight"].as_str().unwrap_or("");
let pax = p["passenger_count"].as_i64().unwrap_or(0) as i32;
let notes = p["notes"].as_str().unwrap_or("");
let t_date = to_time_date(svc_date);
let t_start = to_time_dt(start_dt);
let t_end = to_time_dt(end_dt);
let res = if let Some(rec_id) = line.record_id {
sqlx::query!(
r#"
UPDATE services
SET flight = $1, passenger_count = $2, notes = $3, is_imported = TRUE
WHERE id = $4
"#,
flight,
pax,
notes,
rec_id
)
.execute(pool)
.await
} else {
sqlx::query!(
r#"
INSERT INTO services (
booking_id, service_date, service_time, start_datetime, end_datetime,
service_type_id, origin_id, flight, passenger_count,
source_vehicle, is_imported, notes
)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, TRUE, $11)
"#,
booking_id,
t_date,
time_dec,
t_start,
t_end,
st_id,
origin_id,
flight,
pax,
source_vehicle,
notes
)
.execute(pool)
.await
};
match res {
Ok(_) => applied += 1,
Err(e) => errors.push(format!("Fila {}: {}", line.row, e)),
}
}
Ok((applied, errors))
}
pub async fn export_services_xlsx(pool: &PgPool) -> Result<ByteBuf, AppError> {
let rows = sqlx::query!(
r#"
SELECT s.id,
b.code AS booking_code,
s.service_date,
s.service_time,
st.code AS st_code,
st.name AS st_name,
orig.name AS origin_name,
COALESCE(dest.name, '') AS "destination_name!",
COALESCE(s.flight, '') AS "flight!",
s.passenger_count,
COALESCE(drv.name, '') AS "driver_name!",
COALESCE(gui.name, '') AS "guide_name!",
COALESCE(veh.license_plate, '') AS "license_plate!",
COALESCE(s.source_vehicle, '') AS "source_vehicle!",
s.state,
COALESCE(s.notes, '') AS "notes!"
FROM services s
JOIN bookings b ON b.id = s.booking_id
JOIN service_types st ON st.id = s.service_type_id
JOIN locations orig ON orig.id = s.origin_id
LEFT JOIN locations dest ON dest.id = s.destination_id
LEFT JOIN employees drv ON drv.id = s.driver_id
LEFT JOIN employees gui ON gui.id = s.guide_id
LEFT JOIN vehicles veh ON veh.id = s.vehicle_id
ORDER BY s.service_date DESC, s.service_time ASC
"#
)
.fetch_all(pool)
.await?;
let mut workbook = Workbook::new();
let sheet = workbook.add_worksheet();
sheet.set_name("Servicios").ok();
let header_fmt = Format::new()
.set_bold()
.set_font_color(rust_xlsxwriter::Color::White)
.set_background_color(rust_xlsxwriter::Color::RGB(0x0D9488));
let headers = [
"ID sistema", "Código reserva", "Fecha", "Hora", "Tipo de servicio",
"Origen", "Destino", "Vuelo", "Pasajeros", "Chofer", "Guía",
"Vehículo", "Vehículo (Excel)", "Estado", "Notas",
];
for (col, title) in headers.iter().enumerate() {
sheet.write_string_with_format(0, col as u16, *title, &header_fmt).ok();
}
for (idx, r) in rows.iter().enumerate() {
let row = (idx + 1) as u32;
sheet.write_number(row, 0, r.id as f64).ok();
sheet.write_string(row, 1, &r.booking_code).ok();
sheet.write_string(row, 2, r.service_date.to_string()).ok();
sheet.write_string(row, 3, r.service_time.to_string()).ok();
sheet.write_string(row, 4, format!("{} - {}", r.st_code, r.st_name)).ok();
sheet.write_string(row, 5, &r.origin_name).ok();
sheet.write_string(row, 6, &r.destination_name).ok();
sheet.write_string(row, 7, &r.flight).ok();
sheet.write_number(row, 8, r.passenger_count as f64).ok();
sheet.write_string(row, 9, &r.driver_name).ok();
sheet.write_string(row, 10, &r.guide_name).ok();
sheet.write_string(row, 11, &r.license_plate).ok();
sheet.write_string(row, 12, &r.source_vehicle).ok();
sheet.write_string(row, 13, &r.state).ok();
sheet.write_string(row, 14, &r.notes).ok();
}
let buf = workbook
.save_to_buffer()
.map_err(|e| AppError::Internal(anyhow::anyhow!("Error generando XLSX: {e}")))?;
Ok(buf)
}
