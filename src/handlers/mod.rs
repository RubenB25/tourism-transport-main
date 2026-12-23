use axum::{
    extract::{Multipart, Path, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Form, Json, Router,
};
use chrono::{Duration, Local, NaiveDate, NaiveDateTime, NaiveTime};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgPool;
use std::str::FromStr;
use tower_sessions::Session;
pub mod catalog;
pub mod rpc_bridge;

use crate::{
    auth::{self, SessionUser, SESSION_USER_KEY},
    config::AppConfig,
    error::AppError,
    services::{
        bna, excel_sync, mailer, notification,
        tariff::{self, from_time_date, to_time_date, to_time_dt},
    },
};

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub cfg: AppConfig,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/health", get(|| async { "OK" }))
        .route("/api/cron/bna/:token", get(cron_update_bna))
        .route("/login", get(login_page).post(login_submit))
        .route("/logout", post(logout))
        .route("/", get(dashboard))
        .route("/bookings", get(list_bookings).post(create_booking))
        .route("/bookings/:id/state/:new_state", post(change_booking_state))
        .route("/services", get(list_services).post(create_service))
        .route("/services/:id/state/:new_state", post(change_service_state))
        .route("/services/:id/recalculate", post(recalculate_service_conversion))
        .route("/services/:id/compare-drivers", get(compare_drivers_api))
        .route("/services/:id/assign-driver/:driver_id", post(assign_driver_to_service))
        .route("/sync/preview", post(sync_preview_handler))
        .route("/sync/apply", post(sync_apply_handler))
        .route("/sync/export/services.xlsx", get(sync_export_services))
        .route("/notifications/read", post(mark_notifications_read))
        .route("/mail/send", post(send_mail_handler))
        .route("/public/quote", post(public_client_booking_request))
        .merge(rpc_bridge::routes())

}

async fn cron_update_bna(
    Path(token): Path<String>,
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    if token != state.cfg.cron_secret {
        return Err(AppError::Forbidden);
    }
    let pool = state.pool.clone();
    let rate_type = state.cfg.bna_rate_type.clone();
    let (date, rate) = tokio::spawn(async move {
        bna::update_bna_rate(&pool, &rate_type).await
    })
    .await
    .map_err(|e| AppError::Internal(anyhow::anyhow!(e)))??;

    Ok(Json(json!({
        "ok": true,
        "source": "BNA",
        "date": date.to_string(),
        "usd_to_ars": rate
    })))
}
async fn login_page() -> Html<&'static str> {
    Html(r#"<!DOCTYPE html>
<html lang="es">
<head>
  <meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
  <title>Ingreso · Transporte Turístico Ushuaia</title>
  <script src="https://cdn.tailwindcss.com"></script>
</head>
<body class="bg-slate-100 min-h-screen flex items-center justify-center p-4">
  <form method="post" action="/login" class="bg-white p-8 rounded-xl shadow-md w-full max-w-sm space-y-4">
    <h1 class="text-xl font-bold text-teal-700">Transporte Turístico</h1>
    <p class="text-sm text-slate-500">Operación Ushuaia · Acceso al sistema</p>
    <div>
      <label class="block text-sm font-medium text-slate-700">Usuario</label>
      <input name="username" required class="mt-1 w-full border rounded-lg px-3 py-2" placeholder="admin">
    </div>
    <div>
      <label class="block text-sm font-medium text-slate-700">Contraseña</label>
      <input type="password" name="password" required class="mt-1 w-full border rounded-lg px-3 py-2" placeholder="••••••••">
    </div>
    <button class="w-full bg-teal-600 hover:bg-teal-700 text-white font-semibold py-2 rounded-lg">Entrar</button>
  </form>
</body>
</html>"#)
}

#[derive(Deserialize)]
struct LoginForm {
    username: String,
    password: String,
}

async fn login_submit(
    State(state): State<AppState>,
    session: Session,
    Form(form): Form<LoginForm>,
) -> Result<Response, AppError> {
    if let Some(user) = auth::authenticate(&state.pool, &form.username, &form.password).await? {
        session
            .insert(SESSION_USER_KEY, user)
            .await
            .map_err(|e| AppError::Internal(anyhow::anyhow!(e)))?;
        return Ok(Redirect::to("/").into_response());
    }
    Ok((StatusCode::UNAUTHORIZED, Html("Usuario o contraseña incorrectos. <a href='/login'>Volver</a>")).into_response())
}

async fn logout(session: Session) -> Redirect {
    let _ = session.flush().await;
    Redirect::to("/login")
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

async fn dashboard(
    State(state): State<AppState>,
    user: SessionUser,
) -> Result<Html<String>, AppError> {
    let today = Local::now().date_naive();
    let (_, rate, source) = bna::get_rate_for_date(&state.pool, today)
        .await
        .unwrap_or((today, Decimal::from(1500), "manual".into()));

    let notifications = notification::get_notifications(&state.pool, user.id).await?;
    let unread_count = notifications.iter().filter(|n| !n.read).count();
    let since_date = to_time_date(today - Duration::days(3));

    let services = sqlx::query!(
        r#"
        SELECT s.id, b.code AS booking_code, s.service_date, s.service_time,
               st.code AS st_code, st.name AS st_name,
               orig.name AS origin_name,
               COALESCE(dest.name, '—') AS "destination_name!",
               s.passenger_count,
               COALESCE(s.flight, '') AS "flight!",
               s.state,
               s.amount, s.currency, s.converted_amount, s.target_currency, s.converted,
               COALESCE(drv.name, 'Sin chofer') AS "driver_name!",
               COALESCE(veh.license_plate, 'Sin vehículo') AS "license_plate!"
        FROM services s
        JOIN bookings b ON b.id = s.booking_id
        JOIN service_types st ON st.id = s.service_type_id
        JOIN locations orig ON orig.id = s.origin_id
        LEFT JOIN locations dest ON dest.id = s.destination_id
        LEFT JOIN employees drv ON drv.id = s.driver_id
        LEFT JOIN vehicles veh ON veh.id = s.vehicle_id
        WHERE s.service_date >= $1
        ORDER BY s.service_date ASC, s.service_time ASC
        LIMIT 100
        "#,
        since_date
    )
    .fetch_all(&state.pool)
    .await?;

    let mut rows_html = String::new();
    for s in services {
        let badge = match s.state.as_str() {
            "pending" => "bg-amber-100 text-amber-800",
            "assigned" => "bg-blue-100 text-blue-800",
            "in_progress" => "bg-indigo-100 text-indigo-800",
            "done" => "bg-emerald-100 text-emerald-800",
            _ => "bg-slate-200 text-slate-700",
        };
        rows_html.push_str(&format!(
            r#"<tr class="border-b hover:bg-slate-50">
                <td class="p-3 font-mono text-xs">{}</td>
                <td class="p-3 font-semibold">{}</td>
                <td class="p-3">{} · {}</td>
                <td class="p-3">{} → {}</td>
                <td class="p-3">{} pax {}</td>
                <td class="p-3">{} / {}</td>
                <td class="p-3 text-right">{} {} <span class="text-xs text-slate-400">({} {})</span></td>
                <td class="p-3"><span class="px-2 py-1 rounded text-xs font-medium {}">{}</span></td>
            </tr>"#,
            s.service_date,
            escape_html(&s.booking_code),
            escape_html(&s.st_code),
            escape_html(&s.st_name),
            escape_html(&s.origin_name),
            escape_html(&s.destination_name),
            s.passenger_count,
            escape_html(&s.flight),
            escape_html(&s.driver_name),
            escape_html(&s.license_plate),
            s.amount,
            s.currency,
            s.converted_amount,
            s.target_currency,
            badge,
            s.state
        ));
    }

    let mut notif_html = String::new();
    for n in notifications.iter().take(6) {
        let color = match n.tone.as_str() {
            "danger" => "border-l-4 border-red-500 bg-red-50",
            "warning" => "border-l-4 border-amber-500 bg-amber-50",
            _ => "border-l-4 border-teal-500 bg-teal-50",
        };
        notif_html.push_str(&format!(
            r#"<div class="p-2 rounded text-xs {}"><strong>{}</strong>: {}</div>"#,
            color, escape_html(&n.title), escape_html(&n.body)
        ));
    }

    Ok(Html(format!(
        r#"<!DOCTYPE html>
<html lang="es">
<head>
  <meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
  <title>Operación · Transporte Turístico</title>
  <script src="https://cdn.tailwindcss.com"></script>
</head>
<body class="bg-slate-100 text-slate-800">
  <nav class="bg-teal-700 text-white px-6 py-3 flex justify-between items-center shadow">
    <div class="font-bold text-lg">Transporte Turístico · Ushuaia</div>
    <div class="flex items-center gap-4 text-sm">
      <span class="bg-teal-800 px-3 py-1 rounded">1 USD = {rate} ARS ({source})</span>
      <a href="/sync/export/services.xlsx" class="bg-white text-teal-800 px-3 py-1 rounded font-medium">Exportar Excel</a>
      <span>{}</span>
      <form method="post" action="/logout"><button class="underline">Salir</button></form>
    </div>
  </nav>
  <main class="max-w-7xl mx-auto p-6 space-y-6">
    <section class="grid grid-cols-1 md:grid-cols-3 gap-4">
      <div class="bg-white p-4 rounded-xl shadow-sm col-span-2">
        <h2 class="font-bold text-slate-700 mb-2">Recordatorios Operativos ({unread_count} sin leer)</h2>
        <div class="space-y-2">{notif_html}</div>
      </div>
      <div class="bg-white p-4 rounded-xl shadow-sm space-y-3">
        <h2 class="font-bold text-slate-700">Sincronizar Excel Operadora</h2>
        <form action="/sync/preview" method="post" enctype="multipart/form-data" class="space-y-2">
          <select name="dataset_code" class="w-full border rounded p-2 text-sm">
            <option value="service_excel">Servicios del Excel (bloques)</option>
            <option value="service">Servicios (columnas fijas)</option>
            <option value="booking">Reservas</option>
            <option value="driver">Choferes</option>
          </select>
          <input type="file" name="file" accept=".xlsx" required class="text-xs w-full">
          <button class="w-full bg-teal-600 text-white py-2 rounded text-sm font-semibold">Vista previa diferencias</button>
        </form>
      </div>
    </section>

    <section class="bg-white rounded-xl shadow-sm overflow-x-auto">
      <div class="p-4 border-b flex justify-between items-center">
        <h2 class="font-bold text-slate-700">Servicios Próximos y En Curso</h2>
      </div>
      <table class="w-full text-left text-sm">
        <thead class="bg-slate-50 text-slate-500 text-xs uppercase">
          <tr>
            <th class="p-3">Fecha</th><th class="p-3">Reserva</th><th class="p-3">Servicio</th>
            <th class="p-3">Tramo</th><th class="p-3">Pax / Vuelo</th><th class="p-3">Chofer / Vehículo</th>
            <th class="p-3 text-right">Importe</th><th class="p-3">Estado</th>
          </tr>
        </thead>
        <tbody>{rows_html}</tbody>
      </table>
    </section>
  </main>
</body>
</html>"#,
        user.full_name
    )))
}

async fn list_bookings(
    State(state): State<AppState>,
    _user: SessionUser,
) -> Result<Json<serde_json::Value>, AppError> {
    let rows = sqlx::query!(
        "SELECT id, code, agency_id, group_id, season_id, booking_date, state, notes FROM bookings WHERE active = TRUE ORDER BY booking_date DESC, id DESC"
    )
    .fetch_all(&state.pool)
    .await?;

    let list: Vec<_> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.id, "code": r.code, "agency_id": r.agency_id,
                "group_id": r.group_id, "season_id": r.season_id,
                "booking_date": r.booking_date.to_string(), "state": r.state, "notes": r.notes
            })
        })
        .collect();

    Ok(Json(json!(list)))
}

#[derive(Deserialize)]
struct CreateBookingPayload {
    code: String,
    agency_id: Option<i32>,
    group_id: Option<i32>,
    season_id: Option<i32>,
    booking_date: Option<NaiveDate>,
    notes: Option<String>,
}

async fn create_booking(
    State(state): State<AppState>,
    user: SessionUser,
    Json(payload): Json<CreateBookingPayload>,
) -> Result<Json<serde_json::Value>, AppError> {
    let code = payload.code.trim();
    if code.is_empty() {
        return Err(AppError::Validation("El código de reserva es obligatorio.".into()));
    }
    let date = to_time_date(payload.booking_date.unwrap_or_else(|| Local::now().date_naive()));
    let rec = sqlx::query!(
        r#"
        INSERT INTO bookings (code, agency_id, group_id, season_id, booking_date, responsible_id, notes)
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        RETURNING id
        "#,
        code,
        payload.agency_id,
        payload.group_id,
        payload.season_id,
        date,
        user.id,
        payload.notes
    )
    .fetch_one(&state.pool)
    .await?;

    Ok(Json(json!({ "id": rec.id, "code": code })))
}

async fn change_booking_state(
    State(state): State<AppState>,
    _user: SessionUser,
    Path((id, new_state)): Path<(i32, String)>,
) -> Result<Json<serde_json::Value>, AppError> {
    sqlx::query!("UPDATE bookings SET state = $1 WHERE id = $2", new_state, id)
        .execute(&state.pool)
        .await?;

    match new_state.as_str() {
        "confirmed" => {
            sqlx::query!("UPDATE services SET state = 'assigned' WHERE booking_id = $1 AND state = 'pending'", id)
                .execute(&state.pool)
                .await?;
        }
        "in_progress" => {
            sqlx::query!("UPDATE services SET state = 'in_progress' WHERE booking_id = $1 AND state NOT IN ('done', 'canceled')", id)
                .execute(&state.pool)
                .await?;
        }
        "done" => {
            sqlx::query!("UPDATE services SET state = 'done' WHERE booking_id = $1 AND state NOT IN ('done', 'canceled')", id)
                .execute(&state.pool)
                .await?;
        }
        "canceled" => {
            sqlx::query!("UPDATE services SET state = 'canceled' WHERE booking_id = $1 AND state <> 'canceled'", id)
                .execute(&state.pool)
                .await?;
        }
        "draft" => {
            sqlx::query!("UPDATE services SET state = 'pending' WHERE booking_id = $1 AND state = 'canceled'", id)
                .execute(&state.pool)
                .await?;
        }
        _ => return Err(AppError::Validation("Estado de reserva inválido".into())),
    }

    Ok(Json(json!({ "ok": true, "state": new_state })))
}

async fn list_services(
    State(state): State<AppState>,
    _user: SessionUser,
) -> Result<Json<serde_json::Value>, AppError> {
    let rows = sqlx::query!(
        "SELECT id, booking_id, service_date, service_time, service_type_id, origin_id, destination_id, driver_id, vehicle_id, state, amount, currency, converted_amount, target_currency FROM services ORDER BY service_date, service_time"
    )
    .fetch_all(&state.pool)
    .await?;

    Ok(Json(json!(rows.into_iter().map(|r| json!({
        "id": r.id, "booking_id": r.booking_id, "date": r.service_date.to_string(),
        "time": r.service_time, "service_type_id": r.service_type_id,
        "driver_id": r.driver_id, "vehicle_id": r.vehicle_id, "state": r.state,
        "amount": r.amount, "currency": r.currency,
        "converted_amount": r.converted_amount, "target_currency": r.target_currency
    })).collect::<Vec<_>>())))
}

#[derive(Deserialize)]
struct CreateServicePayload {
    booking_id: i32,
    service_date: NaiveDate,
    service_time: f64,
    service_type_id: i32,
    origin_id: i32,
    destination_id: Option<i32>,
    flight: Option<String>,
    passenger_count: Option<i32>,
    driver_id: Option<i32>,
    guide_id: Option<i32>,
    vehicle_id: Option<i32>,
    amount: Option<Decimal>,
    currency: Option<String>,
    notes: Option<String>,
}

async fn create_service(
    State(state): State<AppState>,
    _user: SessionUser,
    Json(p): Json<CreateServicePayload>,
) -> Result<Json<serde_json::Value>, AppError> {
    let st = sqlx::query!(
        "SELECT estimated_duration FROM service_types WHERE id = $1",
        p.service_type_id
    )
    .fetch_one(&state.pool)
    .await?;

    let hour = (p.service_time.trunc() as u32) % 24;
    let min = ((p.service_time.fract() * 60.0).round() as u32) % 60;
    let start_dt = NaiveDateTime::new(p.service_date, NaiveTime::from_hms_opt(hour, min, 0).unwrap());
    let dur_mins = (st.estimated_duration.to_string().parse::<f64>().unwrap_or(1.0) * 60.0) as i64;
    let end_dt = start_dt + Duration::minutes(dur_mins);

    if let Some(conflict_msg) = tariff::check_resource_overlap(
        &state.pool,
        None,
        p.service_date,
        start_dt,
        end_dt,
        p.driver_id,
        p.vehicle_id,
    )
    .await?
    {
        return Err(AppError::Validation(conflict_msg));
    }

    let route = if let Some(dest_id) = p.destination_id {
        sqlx::query!(
            "SELECT id, distance_km FROM routes WHERE origin_id = $1 AND destination_id = $2 AND active = TRUE LIMIT 1",
            p.origin_id,
            dest_id
        )
        .fetch_optional(&state.pool)
        .await?
    } else {
        None
    };

    let route_id = route.as_ref().map(|r| r.id);
    let distance_km = route.map(|r| r.distance_km).unwrap_or(Decimal::ZERO);

    let amount = p.amount.unwrap_or(Decimal::ZERO);
    let currency = p.currency.unwrap_or_else(|| "USD".into());
    let target_currency = if currency == "USD" { "ARS" } else { "USD" };

    let (converted_amount, used_rate, rate_date, rate_source, converted) = if amount > Decimal::ZERO {
        let (conv, rate, r_date, r_src) =
            bna::convert_amount(&state.pool, amount, &currency, target_currency, Some(p.service_date)).await?;
        (conv, rate, Some(to_time_date(r_date)), Some(r_src), true)
    } else {
        (Decimal::ZERO, Decimal::ZERO, None, None, false)
    };

    let time_dec = Decimal::from_str(&format!("{:.4}", p.service_time)).unwrap_or(Decimal::ZERO);
    let t_date = to_time_date(p.service_date);
    let t_start = to_time_dt(start_dt);
    let t_end = to_time_dt(end_dt);

    let rec = sqlx::query!(
        r#"
        INSERT INTO services (
            booking_id, service_date, service_time, start_datetime, end_datetime,
            service_type_id, origin_id, destination_id, route_id, distance_km,
            flight, passenger_count, driver_id, guide_id, vehicle_id,
            amount, currency, target_currency, converted_amount, used_rate,
            rate_date, rate_source, converted, notes
        )
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23,$24)
        RETURNING id
        "#,
        p.booking_id, t_date, time_dec, t_start, t_end,
        p.service_type_id, p.origin_id, p.destination_id, route_id, distance_km,
        p.flight, p.passenger_count.unwrap_or(0), p.driver_id, p.guide_id, p.vehicle_id,
        amount, currency, target_currency, converted_amount, used_rate,
        rate_date, rate_source, converted, p.notes
    )
    .fetch_one(&state.pool)
    .await?;

    Ok(Json(json!({ "id": rec.id, "converted": converted, "converted_amount": converted_amount })))
}

async fn change_service_state(
    State(state): State<AppState>,
    _user: SessionUser,
    Path((id, new_state)): Path<(i32, String)>,
) -> Result<Json<serde_json::Value>, AppError> {
    sqlx::query!("UPDATE services SET state = $1 WHERE id = $2", new_state, id)
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({ "ok": true, "state": new_state })))
}

async fn recalculate_service_conversion(
    State(state): State<AppState>,
    _user: SessionUser,
    Path(id): Path<i32>,
) -> Result<Json<serde_json::Value>, AppError> {
    let svc = sqlx::query!(
        "SELECT amount, currency, target_currency, service_date FROM services WHERE id = $1",
        id
    )
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::NotFound("Servicio no encontrado".into()))?;

    let svc_naive = from_time_date(svc.service_date);
    let (conv, rate, r_date, r_src) = bna::convert_amount(
        &state.pool,
        svc.amount,
        &svc.currency,
        &svc.target_currency,
        Some(svc_naive),
    )
    .await?;

    let t_r_date = to_time_date(r_date);
    sqlx::query!(
        r#"
        UPDATE services
        SET converted_amount = $1, used_rate = $2, rate_date = $3, rate_source = $4, converted = TRUE
        WHERE id = $5
        "#,
        conv,
        rate,
        t_r_date,
        r_src,
        id
    )
    .execute(&state.pool)
    .await?;

    Ok(Json(json!({
        "ok": true,
        "converted_amount": conv,
        "used_rate": rate,
        "rate_date": r_date.to_string(),
        "rate_source": r_src
    })))
}

async fn compare_drivers_api(
    State(state): State<AppState>,
    _user: SessionUser,
    Path(id): Path<i32>,
) -> Result<Json<serde_json::Value>, AppError> {
    let rows = tariff::build_driver_comparison(&state.pool, id).await?;
    Ok(Json(json!(rows)))
}

async fn assign_driver_to_service(
    State(state): State<AppState>,
    _user: SessionUser,
    Path((service_id, driver_id)): Path<(i32, i32)>,
) -> Result<Json<serde_json::Value>, AppError> {
    let svc = sqlx::query!(
        "SELECT service_date, start_datetime, end_datetime, vehicle_id FROM services WHERE id = $1",
        service_id
    )
    .fetch_one(&state.pool)
    .await?;

    let s_date = from_time_date(svc.service_date);
    let s_start = NaiveDateTime::new(
        from_time_date(svc.start_datetime.date()),
        NaiveTime::from_hms_opt(svc.start_datetime.hour() as u32, svc.start_datetime.minute() as u32, svc.start_datetime.second() as u32).unwrap(),
    );
    let s_end = NaiveDateTime::new(
        from_time_date(svc.end_datetime.date()),
        NaiveTime::from_hms_opt(svc.end_datetime.hour() as u32, svc.end_datetime.minute() as u32, svc.end_datetime.second() as u32).unwrap(),
    );

    if let Some(conflict) = tariff::check_resource_overlap(
        &state.pool,
        Some(service_id),
        s_date,
        s_start,
        s_end,
        Some(driver_id),
        svc.vehicle_id,
    )
    .await?
    {
        return Err(AppError::Validation(conflict));
    }

    sqlx::query!(
        "UPDATE services SET driver_id = $1, state = CASE WHEN state = 'pending' THEN 'assigned' ELSE state END WHERE id = $2",
        driver_id,
        service_id
    )
    .execute(&state.pool)
    .await?;

    Ok(Json(json!({ "ok": true })))
}

async fn sync_preview_handler(
    State(state): State<AppState>,
    _user: SessionUser,
    mut multipart: Multipart,
) -> Result<Json<excel_sync::PreviewSummary>, AppError> {
    let mut dataset_code = "service_excel".to_string();
    let mut file_bytes = Vec::new();
    let mut filename = "import.xlsx".to_string();

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::Validation(format!("Error leyendo formulario: {e}")))?
    {
        match field.name() {
            Some("dataset_code") => {
                dataset_code = field.text().await.unwrap_or(dataset_code);
            }
            Some("file") => {
                if let Some(name) = field.file_name() {
                    filename = name.to_string();
                }
                file_bytes = field
                    .bytes()
                    .await
                    .map_err(|e| AppError::Validation(format!("Error leyendo archivo: {e}")))?
                    .to_vec();
            }
            _ => {}
        }
    }

    if file_bytes.is_empty() {
        return Err(AppError::Validation("Subí un archivo .xlsx antes de continuar.".into()));
    }

    let summary = excel_sync::preview_xlsx(
        &state.pool,
        &dataset_code,
        &file_bytes,
        &filename,
        None,
        true,
    )
    .await?;

    Ok(Json(summary))
}

#[derive(Deserialize)]
struct ApplySyncRequest {
    lines: Vec<excel_sync::DiffLine>,
    allow_create: bool,
}

async fn sync_apply_handler(
    State(state): State<AppState>,
    _user: SessionUser,
    Json(req): Json<ApplySyncRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    let (applied, errors) =
        excel_sync::apply_service_lines(&state.pool, &req.lines, req.allow_create).await?;
    Ok(Json(json!({ "applied": applied, "errors": errors })))
}

async fn sync_export_services(
    State(state): State<AppState>,
    _user: SessionUser,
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
struct MarkReadPayload {
    keys: Vec<String>,
}

async fn mark_notifications_read(
    State(state): State<AppState>,
    user: SessionUser,
    Json(payload): Json<MarkReadPayload>,
) -> Result<Json<serde_json::Value>, AppError> {
    notification::mark_read(&state.pool, user.id, &payload.keys).await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct SendMailPayload {
    entity_type: String,
    entity_id: i32,
    email_to: String,
    subject: String,
    header_html: Option<String>,
    body_html: String,
    signature_html: Option<String>,
}

async fn send_mail_handler(
    State(state): State<AppState>,
    user: SessionUser,
    Json(p): Json<SendMailPayload>,
) -> Result<Json<serde_json::Value>, AppError> {
    let header = p.header_html.unwrap_or_else(|| "<p>Estimados:</p>".into());
    let sig = p
        .signature_html
        .unwrap_or_else(|| format!("<p>Saludos cordiales,<br/>{}</p>", user.full_name));

    mailer::send_composed_email(
        &state.pool,
        &state.cfg,
        user.id,
        &p.entity_type,
        p.entity_id,
        &p.email_to,
        &p.subject,
        &header,
        &p.body_html,
        &sig,
    )
    .await?;

    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize, Serialize)]
struct PublicQuoteRequest {
    client_name: String,
    client_email: String,
    client_phone: Option<String>,
    service_date: NaiveDate,
    service_time: f64,
    service_type_id: i32,
    origin_id: i32,
    destination_id: Option<i32>,
    passenger_count: i32,
    flight: Option<String>,
    notes: Option<String>,
}

async fn public_client_booking_request(
    State(state): State<AppState>,
    Json(req): Json<PublicQuoteRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    if req.client_name.trim().is_empty() || req.client_email.trim().is_empty() {
        return Err(AppError::Validation("Nombre y email son obligatorios.".into()));
    }

    let code = format!("WEB-{}", Local::now().format("%Y%m%d%H%M%S"));
    let full_notes = format!(
        "Solicitud Web | Cliente: {} | Email: {} | Tel: {} | {}",
        req.client_name,
        req.client_email,
        req.client_phone.as_deref().unwrap_or("-"),
        req.notes.as_deref().unwrap_or("")
    );

    let booking = sqlx::query!(
        "INSERT INTO bookings (code, booking_date, state, notes) VALUES ($1, CURRENT_DATE, 'draft', $2) RETURNING id",
        code,
        full_notes
    )
    .fetch_one(&state.pool)
    .await?;

    let hour = (req.service_time.trunc() as u32) % 24;
    let min = ((req.service_time.fract() * 60.0).round() as u32) % 60;
    let start_dt = NaiveDateTime::new(req.service_date, NaiveTime::from_hms_opt(hour, min, 0).unwrap());
    let end_dt = start_dt + Duration::hours(1);
    let time_dec = Decimal::from_str(&format!("{:.4}", req.service_time)).unwrap_or(Decimal::ZERO);

    let t_date = to_time_date(req.service_date);
    let t_start = to_time_dt(start_dt);
    let t_end = to_time_dt(end_dt);

    sqlx::query!(
        r#"
        INSERT INTO services (
            booking_id, service_date, service_time, start_datetime, end_datetime,
            service_type_id, origin_id, destination_id, flight, passenger_count, notes
        )
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)
        "#,
        booking.id,
        t_date,
        time_dec,
        t_start,
        t_end,
        req.service_type_id,
        req.origin_id,
        req.destination_id,
        req.flight,
        req.passenger_count.max(1),
        full_notes
    )
    .execute(&state.pool)
    .await?;

    Ok(Json(json!({
        "ok": true,
        "booking_code": code,
        "message": "Solicitud recibida. Nuestro equipo confirmará su traslado a la brevedad."
    })))
}
