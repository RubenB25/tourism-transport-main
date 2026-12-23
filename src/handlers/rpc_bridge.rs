
use axum::{
    extract::{Query, State},
    http::header,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use chrono::{Duration, Local, NaiveDate, NaiveDateTime, NaiveTime};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::HashMap;
use std::str::FromStr;
use tower_sessions::Session;

use crate::{
    auth::{self, SessionUser, SESSION_USER_KEY},
    error::AppError,
    handlers::{catalog, AppState},
    services::{
        bna, excel_sync, mailer, notification,
        tariff::{self, from_time_date, to_time_date},
    },
};

type JsonMap = Map<String, Value>;
type JsonList = Vec<Value>;
type QueryMap = HashMap<String, String>;
type StringList = Vec<String>;
type OptString = Option<String>;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/login", post(api_login))
        .route("/api/logout", post(api_logout))
        .route("/api/me", get(api_me))
        .route("/api/rpc", post(api_rpc))
        .route("/api/availability", post(api_availability))
        .route("/api/notifications", get(api_notifications_get).post(api_notifications_post))
        .route("/api/sync/datasets", get(api_sync_datasets))
        .route("/api/sync/preview", post(api_sync_preview))
        .route("/api/sync/apply", post(api_sync_apply))
        .route("/api/sync/export", get(api_sync_export))
}

#[derive(Deserialize)]
struct ApiLoginReq {
    login: Option<String>,
    username: Option<String>,
    password: String,
}

async fn api_login(
    State(state): State<AppState>,
    session: Session,
    Json(req): Json<ApiLoginReq>,
) -> Result<Json<Value>, AppError> {
    let uname = req.login.or(req.username).unwrap_or_default();
    let Some(user) = auth::authenticate(&state.pool, &uname, &req.password).await? else {
        return Err(AppError::Unauthorized);
    };
    session
        .insert(SESSION_USER_KEY, user.clone())
        .await
        .map_err(|e| AppError::Internal(anyhow::anyhow!(e)))?;

    Ok(Json(json!({
        "ok": true,
        "user": {
            "uid": user.id,
            "name": user.full_name,
            "username": user.username,
            "is_admin": user.is_admin(),
            "only_transport": user.is_only_transport()
        }
    })))
}

async fn api_logout(session: Session) -> Json<Value> {
    let _ = session.flush().await;
    Json(json!({ "ok": true }))
}

async fn api_me(user: SessionUser) -> Json<Value> {
    Json(json!({
        "uid": user.id,
        "name": user.full_name,
        "username": user.username,
        "is_admin": user.is_admin(),
        "only_transport": user.is_only_transport()
    }))
}

#[derive(Deserialize)]
struct AvailabilityReq {
    driver_id: Option<i32>,
    vehicle_id: Option<i32>,
    date: String,
    time: f64,
    service_type_id: Option<i32>,
    service_id: Option<i32>,
}

async fn api_availability(
    State(state): State<AppState>,
    _user: SessionUser,
    Json(req): Json<AvailabilityReq>,
) -> Result<Json<Value>, AppError> {
    let Ok(svc_date) = NaiveDate::parse_from_str(&req.date, "%Y-%m-%d") else {
        return Ok(Json(json!({ "conflict": Value::Null })));
    };
    let dur_hours = if let Some(st_id) = req.service_type_id {
        sqlx::query_scalar::<_, Decimal>("SELECT estimated_duration FROM service_types WHERE id = $1")
            .bind(st_id)
            .fetch_optional(&state.pool)
            .await?
            .and_then(|d| f64::from_str(&d.to_string()).ok())
            .unwrap_or(1.0)
    } else {
        1.0
    };

    let hour = (req.time.trunc() as u32) % 24;
    let min = ((req.time.fract() * 60.0).round() as u32) % 60;
    let start_dt = NaiveDateTime::new(svc_date, NaiveTime::from_hms_opt(hour, min, 0).unwrap());
    let end_dt = start_dt + Duration::minutes((dur_hours * 60.0) as i64);

    let msg = tariff::check_resource_overlap(
        &state.pool,
        req.service_id,
        svc_date,
        start_dt,
        end_dt,
        req.driver_id,
        req.vehicle_id,
    )
    .await?;

    Ok(Json(json!({
        "conflict": msg.map(|m| json!({ "message": m }))
    })))
}

async fn api_notifications_get(
    State(state): State<AppState>,
    user: SessionUser,
) -> Result<Json<Value>, AppError> {
    let items = notification::get_notifications(&state.pool, user.id).await?;
    let unread = items.iter().filter(|i| !i.read).count();
    Ok(Json(json!({ "items": items, "unread": unread })))
}

#[derive(Deserialize)]
struct NotifPostReq {
    keys: Vec<String>,
}

async fn api_notifications_post(
    State(state): State<AppState>,
    user: SessionUser,
    Json(req): Json<NotifPostReq>,
) -> Result<Json<Value>, AppError> {
    notification::mark_read(&state.pool, user.id, &req.keys).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn api_sync_datasets(
    State(state): State<AppState>,
    _user: SessionUser,
) -> Result<Json<Value>, AppError> {
    let rows = sqlx::query(
        "SELECT id, code, name, target_table, source_format, sheet_name, key_strategy, template_filename FROM sync_datasets WHERE active = TRUE AND code = 'service_excel' ORDER BY sequence, id"
    )
    .fetch_all(&state.pool)
    .await?;

    let list: JsonList = rows
        .into_iter()
        .map(|r| {
            let sheet: Option<String> = r.get("sheet_name");
            let tpl: Option<String> = r.get("template_filename");
            let sheets: Vec<String> = sheet.clone().into_iter().collect();
            json!({
                "id": r.get::<i32, _>("id"),
                "code": r.get::<String, _>("code"),
                "name": r.get::<String, _>("name"),
                "model_name": r.get::<String, _>("target_table"),
                "key_strategy": r.get::<String, _>("key_strategy"),
                "mapping_count": 12,
                "source_format": r.get::<String, _>("source_format"),
                "sheet_name": sheet.unwrap_or_default(),
                "template_sheets": if tpl.is_some() { sheets } else { vec![] }
            })
        })
        .collect();

    Ok(Json(json!({ "items": list })))
}

#[derive(Deserialize)]
struct SyncPreviewJsonReq {
    dataset: i32,
    filename: String,
    data: String,
    sheet_name: Option<String>,
    allow_create: Option<bool>,
}

async fn api_sync_preview(
    State(state): State<AppState>,
    user: SessionUser,
    Json(req): Json<SyncPreviewJsonReq>,
) -> Result<Json<Value>, AppError> {
    let code = sqlx::query_scalar::<_, String>("SELECT code FROM sync_datasets WHERE id = $1")
        .bind(req.dataset)
        .fetch_optional(&state.pool)
        .await?
        .unwrap_or_else(|| "service_excel".into());
    if code != "service_excel" {
        return Err(AppError::Validation(
            "Por ahora solo se puede sincronizar el Excel de servicios de la operadora.".into(),
        ));
    }

    let bytes = B64
        .decode(req.data.trim())
        .map_err(|_| AppError::Validation("Archivo base64 inválido".into()))?;

    let summary = excel_sync::preview_xlsx(
        &state.pool,
        &code,
        &bytes,
        &req.filename,
        req.sheet_name.as_deref(),
        req.allow_create.unwrap_or(true),
    )
    .await?;

    let lines: JsonList = summary
        .lines
        .iter()
        .enumerate()
        .map(|(idx, l)| {
            json!({
                "id": idx + 1,
                "row": l.row,
                "key": l.key,
                "record_id": l.record_id.unwrap_or(0),
                "record_name": l.record_name.clone().unwrap_or_default(),
                "status": l.status,
                "changes": serde_json::to_string(&l.changes).unwrap_or_else(|_| "[]".into()),
                "payload": serde_json::to_string(&l.payload).unwrap_or_else(|_| "{}".into()),
                "message": l.message,
                "apply": l.apply
            })
        })
        .collect();

    // Las líneas se guardan en el servidor: al aplicar, el navegador solo manda cuáles.
    let import_id = sqlx::query_scalar::<_, i32>(
        "INSERT INTO sync_imports (user_id, lines) VALUES ($1, $2) RETURNING id",
    )
    .bind(user.id)
    .bind(json!(summary.lines))
    .fetch_one(&state.pool)
    .await?;

    Ok(Json(json!({
        "import_id": import_id,
        "summary": {
            "rows": summary.rows,
            "changed": summary.changed,
            "new": summary.new,
            "conflict": summary.conflict,
            "invalid": summary.invalid,
            "skipped": summary.skipped
        },
        "lines": lines
    })))
}

#[derive(Deserialize)]
struct SyncApplyJsonReq {
    import_id: i32,
    line_ids: Vec<usize>,
    allow_create: Option<bool>,
}

async fn api_sync_apply(
    State(state): State<AppState>,
    user: SessionUser,
    Json(req): Json<SyncApplyJsonReq>,
) -> Result<Json<Value>, AppError> {
    let stored = sqlx::query_scalar::<_, Value>(
        "SELECT lines FROM sync_imports WHERE id = $1 AND user_id = $2",
    )
    .bind(req.import_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::NotFound("La vista previa ya no existe. Volvé a subir el Excel.".into()))?;
    let all: Vec<excel_sync::DiffLine> =
        serde_json::from_value(stored).map_err(|e| AppError::Internal(e.into()))?;

    let lines: Vec<excel_sync::DiffLine> = all
        .into_iter()
        .enumerate()
        .filter(|(idx, _)| req.line_ids.contains(&(idx + 1)))
        .map(|(_, mut l)| {
            l.apply = true;
            l
        })
        .collect();

    let (applied, errors) =
        excel_sync::apply_service_lines(&state.pool, &lines, req.allow_create.unwrap_or(true)).await?;
    let err_objs: JsonList = errors
        .into_iter()
        .map(|m| json!({ "row": 0, "message": m }))
        .collect();
    Ok(Json(json!({ "applied": applied, "errors": err_objs })))
}

async fn api_sync_export(
    State(state): State<AppState>,
    _user: SessionUser,
    Query(_q): Query<QueryMap>,
) -> Result<Response, AppError> {
    let bytes = excel_sync::export_services_xlsx(&state.pool).await?;
    Ok((
        [
            (
                header::CONTENT_TYPE,
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ),
            (
                header::CONTENT_DISPOSITION,
                r#"attachment; filename="Servicios_Transporte.xlsx""#,
            ),
        ],
        bytes,
    )
        .into_response())
}

#[derive(Deserialize)]
struct RpcRequest {
    model: String,
    method: String,
    args: Option<JsonList>,
    kwargs: Option<JsonMap>,
}

fn extract_ids(args: &[Value]) -> Vec<i32> {
    let Some(first) = args.first() else {
        return vec![];
    };
    if let Some(arr) = first.as_array() {
        arr.iter()
            .filter_map(|v| v.as_i64().map(|n| n as i32))
            .collect()
    } else if let Some(n) = first.as_i64() {
        vec![n as i32]
    } else {
        vec![]
    }
}

async fn api_rpc(
    State(state): State<AppState>,
    user: SessionUser,
    Json(req): Json<RpcRequest>,
) -> Result<Json<Value>, AppError> {
    let args = req.args.unwrap_or_default();
    let kwargs = req.kwargs.unwrap_or_default();
    let context = kwargs
        .get("context")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();

    // 1. Wizards especiales de Odoo (Comparativa de choferes y Compositor de correo)
    if req.model == "tourism.driver.comparison" && req.method == "default_get" {
        let svc_id = context
            .get("default_service_id")
            .and_then(|v| v.as_i64())
            .unwrap_or(0) as i32;
        let rows = tariff::build_driver_comparison(&state.pool, svc_id).await?;
        let commands: JsonList = rows
            .into_iter()
            .map(|r| {
                json!([
                    0,
                    0,
                    {
                        "sequence": r.sequence,
                        "driver_id": r.driver_id,
                        "tariff_id": r.tariff_id,
                        "distance_km": r.distance_km,
                        "passenger_count": r.passenger_count,
                        "base_amount": r.base_amount,
                        "per_km_amount": r.per_km_amount,
                        "per_passenger_amount": r.per_passenger_amount,
                        "estimated_cost_ars": r.estimated_cost_ars,
                        "revenue_ars": r.revenue_ars,
                        "margin_ars": r.margin_ars,
                        "margin_pct": r.margin_pct,
                        "is_best": r.is_best,
                        "is_current": r.is_current
                    }
                ])
            })
            .collect();
        return Ok(Json(json!({ "result": { "service_id": svc_id, "line_ids": commands } })));
    }

    if req.model == "tourism.mail.composer" {
        let res_id = context.get("default_res_id").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
        if req.method == "default_get" {
            let email = sqlx::query_scalar::<_, Option<String>>(
                "SELECT a.email FROM services s JOIN bookings b ON b.id = s.booking_id
                 JOIN agencies a ON a.id = b.agency_id WHERE s.id = $1",
            )
            .bind(res_id)
            .fetch_optional(&state.pool)
            .await?
            .flatten()
            .unwrap_or_default();
            return Ok(Json(json!({
                "result": {
                    "email_to": email,
                    "subject": format!("Detalle de servicio #{res_id}"),
                    "header": "<p>Estimados,</p>",
                    "body": format!("<p>Adjuntamos la información operativa correspondiente al servicio #{res_id}.</p>"),
                    "signature": format!("<p>Saludos cordiales,<br/>{}</p>", user.full_name)
                }
            })));
        }
        if req.method == "send" {
            let payload = args.first().cloned().unwrap_or_else(|| json!({}));
            let text = |k: &str| payload[k].as_str().unwrap_or("").to_string();
            mailer::send_composed_email(
                &state.pool,
                &state.cfg,
                user.id,
                "tourism.service",
                res_id,
                &text("email_to"),
                &text("subject"),
                &text("header"),
                &text("body"),
                &text("signature"),
            )
            .await?;
            return Ok(Json(json!({ "result": true })));
        }
    }

    let Some((table, cols)) = catalog::table_for(&req.model) else {
        return Err(AppError::NotFound(format!("Modelo no soportado: {}", req.model)));
    };

    // 2. Acciones de estado y botones personalizados
    if req.method.starts_with("action_") {
        for id in extract_ids(&args) {
            run_action(&state, table, &req.method, id).await?;
        }
        return Ok(Json(json!({ "result": true })));
    }
    // 3. Datos (ver catalog.rs)
    let domain: JsonList = args.first().and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let limit = kwargs.get("limit").and_then(|v| v.as_i64()).unwrap_or(200);
    let order = kwargs.get("order").and_then(|v| v.as_str());

    let result = match req.method.as_str() {
        "fields_get" => {
            let wanted: Vec<String> = domain.iter().filter_map(|v| v.as_str().map(String::from)).collect();
            catalog::fields_get(table, cols, &wanted)
        }
        "default_get" => catalog::default_get(table, cols),
        "search_count" => json!(catalog::count(&state.pool, table, cols, &domain).await?),
        "read" => {
            let filter = [json!(["id", "in", extract_ids(&args)])];
            json!(catalog::search_read(&state.pool, table, cols, &filter, 1000, order).await?)
        }
        "search_read" | "search" | "name_search" => {
            let rows = catalog::search_read(&state.pool, table, cols, &domain, limit, order).await?;
            match req.method.as_str() {
                "search" => json!(rows.iter().map(|r| r["id"].clone()).collect::<JsonList>()),
                "name_search" => json!(rows.iter().map(|r| json!([r["id"], r["display_name"]])).collect::<JsonList>()),
                _ => json!(rows),
            }
        }
        "create" => {
            let payload = args.first().and_then(|v| v.as_object()).cloned().unwrap_or_default();
            json!(catalog::create(&state.pool, table, cols, &payload, user.id).await?)
        }
        "write" => {
            let payload = args.get(1).and_then(|v| v.as_object()).cloned().unwrap_or_default();
            catalog::write(&state.pool, table, cols, &extract_ids(&args), &payload).await?;
            json!(true)
        }
        "unlink" => {
            catalog::unlink(&state.pool, table, &extract_ids(&args)).await?;
            json!(true)
        }
        _ => {
            return Err(AppError::Validation(format!(
                "Método RPC no soportado: {}.{}",
                req.model, req.method
            )))
        }
    };
    Ok(Json(json!({ "result": result })))
}

async fn run_action(state: &AppState, table: &str, method: &str, id: i32) -> Result<(), AppError> {
    let pool = &state.pool;
    let new_state = match (table, method) {
        ("bookings", "action_confirm") => "confirmed",
        ("services", "action_assign") => "assigned",
        ("services", "action_reset") => "pending",
        ("bookings" | "services", "action_start") => "in_progress",
        ("bookings" | "services", "action_done") => "done",
        ("bookings" | "services", "action_cancel") => "canceled",
        ("services", "action_recalculate_conversion") => {
            let row = sqlx::query!(
                "SELECT amount, currency, target_currency, service_date FROM services WHERE id = $1",
                id
            )
            .fetch_one(pool)
            .await?;
            let (conv, rate, r_date, r_src) = bna::convert_amount(
                pool,
                row.amount,
                &row.currency,
                &row.target_currency,
                Some(from_time_date(row.service_date)),
            )
            .await?;
            sqlx::query!(
                "UPDATE services SET converted_amount = $1, used_rate = $2, rate_date = $3, rate_source = $4, converted = TRUE WHERE id = $5",
                conv, rate, to_time_date(r_date), r_src, id
            )
            .execute(pool)
            .await?;
            return Ok(());
        }
        ("currency_rates", "action_update_bna") => {
            bna::update_bna_rate(pool, &state.cfg.bna_rate_type).await?;
            return Ok(());
        }
        _ => return Err(AppError::Validation(format!("Acción no soportada: {method}"))),
    };

    let sql = format!("UPDATE {table} SET state = $1 WHERE id = $2");
    sqlx::query(&sql).bind(new_state).bind(id).execute(pool).await?;

    if table == "bookings" {
        let sql = match new_state {
            "confirmed" => "UPDATE services SET state = 'assigned' WHERE booking_id = $1 AND state = 'pending'",
            "canceled" => "UPDATE services SET state = 'canceled' WHERE booking_id = $1 AND state <> 'canceled'",
            "done" => "UPDATE services SET state = 'done' WHERE booking_id = $1 AND state NOT IN ('done','canceled')",
            _ => "UPDATE services SET state = 'in_progress' WHERE booking_id = $1 AND state NOT IN ('done','canceled')",
        };
        sqlx::query(sql).bind(id).execute(pool).await?;
    }
    Ok(())
}
