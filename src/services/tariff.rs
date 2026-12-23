use chrono::{Datelike, NaiveDate, NaiveDateTime, Timelike};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde::Serialize;
use sqlx::PgPool;

use crate::{error::AppError, models::DriverTariff, services::bna};

pub fn to_time_date(d: NaiveDate) -> time::Date {
    let m = time::Month::try_from(d.month() as u8).unwrap_or(time::Month::January);
    time::Date::from_calendar_date(d.year(), m, d.day() as u8).unwrap()
}

pub fn from_time_date(d: time::Date) -> NaiveDate {
    NaiveDate::from_ymd_opt(d.year(), d.month() as u8 as u32, d.day() as u32).unwrap()
}

pub fn to_time_dt(dt: NaiveDateTime) -> time::PrimitiveDateTime {
    let d = to_time_date(dt.date());
    let t = time::Time::from_hms(dt.hour() as u8, dt.minute() as u8, dt.second() as u8).unwrap();
    time::PrimitiveDateTime::new(d, t)
}

#[derive(Debug, Serialize)]
pub struct DriverComparisonRow {
    pub sequence: usize,
    pub driver_id: i32,
    pub driver_name: String,
    pub tariff_id: i32,
    pub distance_km: Decimal,
    pub passenger_count: i32,
    pub base_amount: Decimal,
    pub per_km_amount: Decimal,
    pub per_passenger_amount: Decimal,
    pub estimated_cost_ars: Decimal,
    pub revenue_ars: Decimal,
    pub margin_ars: Decimal,
    pub margin_pct: Decimal,
    pub is_best: bool,
    pub is_current: bool,
}

pub async fn validate_tariff_overlap(
    pool: &PgPool,
    tariff_id: Option<i32>,
    driver_id: i32,
    service_type_id: Option<i32>,
    from_km: Decimal,
    to_km: Decimal,
) -> Result<(), AppError> {
    if from_km < Decimal::ZERO || to_km < Decimal::ZERO {
        return Err(AppError::Validation("Los rangos de distancia no pueden ser negativos.".into()));
    }
    if to_km > Decimal::ZERO && to_km <= from_km {
        return Err(AppError::Validation(
            "'Hasta (km)' debe ser mayor que 'Desde (km)', o 0 para sin límite.".into(),
        ));
    }

    let others = sqlx::query!(
        r#"
        SELECT id, from_km, to_km
        FROM driver_tariffs
        WHERE driver_id = $1
          AND active = TRUE
          AND ($2::int IS NULL OR id <> $2)
          AND (service_type_id IS NULL OR service_type_id = $3)
        "#,
        driver_id,
        tariff_id,
        service_type_id
    )
    .fetch_all(pool)
    .await?;

    let new_upper = if to_km == Decimal::ZERO { Decimal::MAX } else { to_km };

    for o in others {
        let other_upper = if o.to_km == Decimal::ZERO { Decimal::MAX } else { o.to_km };
        if from_km < other_upper && o.from_km < new_upper {
            return Err(AppError::Validation(
                "El rango de kilómetros se solapa con otra tarifa activa de este chofer.".into(),
            ));
        }
    }
    Ok(())
}

pub async fn find_tariff_for_service(
    pool: &PgPool,
    driver_id: i32,
    service_type_id: i32,
    distance_km: Decimal,
) -> Result<Option<DriverTariff>, AppError> {
    let row = sqlx::query_as::<_, DriverTariff>(
        r#"
        SELECT id, driver_id, service_type_id, from_km, to_km,
               base_amount, per_km_amount, per_passenger_amount, currency, active
        FROM driver_tariffs
        WHERE driver_id = $1
          AND active = TRUE
          AND (service_type_id IS NULL OR service_type_id = $2)
          AND from_km <= $3
          AND (to_km = 0 OR to_km >= $3)
        ORDER BY service_type_id DESC NULLS LAST, from_km DESC, id DESC
        LIMIT 1
        "#,
    )
    .bind(driver_id)
    .bind(service_type_id)
    .bind(distance_km)
    .fetch_optional(pool)
    .await?;

    Ok(row)
}

pub async fn build_driver_comparison(
    pool: &PgPool,
    service_id: i32,
) -> Result<Vec<DriverComparisonRow>, AppError> {
    let svc = sqlx::query!(
        r#"
        SELECT id, service_date, service_type_id, distance_km, passenger_count,
               driver_id, amount, currency
        FROM services
        WHERE id = $1
        "#,
        service_id
    )
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AppError::NotFound("Servicio no encontrado".into()))?;

    let svc_naive_date = from_time_date(svc.service_date);

    let revenue_ars = if svc.amount > Decimal::ZERO {
        bna::convert_amount(pool, svc.amount, &svc.currency, "ARS", Some(svc_naive_date))
            .await?
            .0
    } else {
        Decimal::ZERO
    };

    let drivers = sqlx::query!(
        r#"
        SELECT id, name
        FROM employees
        WHERE job_role = 'driver' AND active = TRUE
        ORDER BY name
        "#
    )
    .fetch_all(pool)
    .await?;

    let mut rows = Vec::new();
    for drv in drivers {
        let Some(tariff) =
            find_tariff_for_service(pool, drv.id, svc.service_type_id, svc.distance_km).await?
        else {
            continue;
        };

        let raw_cost = tariff.cost_for(svc.distance_km, svc.passenger_count);
        let cost_ars = if tariff.currency == "ARS" {
            raw_cost.round_dp(2)
        } else {
            bna::convert_amount(pool, raw_cost, &tariff.currency, "ARS", Some(svc_naive_date))
                .await?
                .0
        };

        let margin = (revenue_ars - cost_ars).round_dp(2);
        let margin_pct = if revenue_ars > Decimal::ZERO {
            ((margin / revenue_ars) * dec!(100)).round_dp(2)
        } else {
            Decimal::ZERO
        };

        rows.push(DriverComparisonRow {
            sequence: 0,
            driver_id: drv.id,
            driver_name: drv.name,
            tariff_id: tariff.id,
            distance_km: svc.distance_km,
            passenger_count: svc.passenger_count,
            base_amount: tariff.base_amount,
            per_km_amount: tariff.per_km_amount,
            per_passenger_amount: tariff.per_passenger_amount,
            estimated_cost_ars: cost_ars,
            revenue_ars,
            margin_ars: margin,
            margin_pct,
            is_best: false,
            is_current: svc.driver_id == Some(drv.id),
        });
    }

    rows.sort_by(|a, b| {
        b.margin_ars
            .cmp(&a.margin_ars)
            .then_with(|| a.estimated_cost_ars.cmp(&b.estimated_cost_ars))
    });

    for (idx, item) in rows.iter_mut().enumerate() {
        item.sequence = idx + 1;
        item.is_best = idx == 0;
    }

    Ok(rows)
}

pub async fn check_resource_overlap<'e>(
    db: impl sqlx::PgExecutor<'e>,
    service_id: Option<i32>,
    service_date: NaiveDate,
    start_dt: NaiveDateTime,
    end_dt: NaiveDateTime,
    driver_id: Option<i32>,
    vehicle_id: Option<i32>,
) -> Result<Option<String>, AppError> {
    if driver_id.is_none() && vehicle_id.is_none() {
        return Ok(None);
    }

    let t_date = to_time_date(service_date);
    let t_start = to_time_dt(start_dt);
    let t_end = to_time_dt(end_dt);

    let conflict = sqlx::query!(
        r#"
        SELECT s.id,
               st.name AS service_type_name,
               COALESCE(e.name, 'Sin asignar') AS "driver_name!",
               COALESCE(v.license_plate, 'Sin asignar') AS "license_plate!"
        FROM services s
        JOIN service_types st ON st.id = s.service_type_id
        LEFT JOIN employees e ON e.id = s.driver_id
        LEFT JOIN vehicles v ON v.id = s.vehicle_id
        WHERE s.service_date = $1
          AND s.state NOT IN ('done', 'canceled')
          AND ($2::int IS NULL OR s.id <> $2)
          AND s.start_datetime < $4
          AND s.end_datetime > $3
          AND (
              ($5::int IS NOT NULL AND s.driver_id = $5)
              OR ($6::int IS NOT NULL AND s.vehicle_id = $6)
          )
        LIMIT 1
        "#,
        t_date,
        service_id,
        t_start,
        t_end,
        driver_id,
        vehicle_id
    )
    .fetch_optional(db)
    .await?;

    Ok(conflict.map(|c| {
        format!(
            "Conflicto de horario con servicio #{} ({}) - Chofer: {}, Vehículo: {}",
            c.id, c.service_type_name, c.driver_name, c.license_plate
        )
    }))
}
