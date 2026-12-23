use chrono::{Duration, Local};
use serde::Serialize;
use sqlx::PgPool;
use std::collections::HashSet;

use crate::{
    error::AppError,
    services::tariff::{from_time_date, to_time_date},
};

#[derive(Debug, Serialize)]
pub struct NotificationItem {
    pub key: String,
    pub title: String,
    pub body: String,
    pub when: String,
    pub tone: String,
    pub icon: String,
    pub href: String,
    pub read: bool,
    #[serde(skip)]
    pub sort_rank: (u8, String, String, u8),
}

pub async fn get_notifications(pool: &PgPool, user_id: i32) -> Result<Vec<NotificationItem>, AppError> {
    let today = Local::now().date_naive();
    let horizon = to_time_date(today + Duration::days(2));

    let read_rows = sqlx::query!(
        "SELECT notif_key FROM notification_reads WHERE user_id = $1",
        user_id
    )
    .fetch_all(pool)
    .await?;
    let read_keys: HashSet<String> = read_rows.into_iter().map(|r| r.notif_key).collect();

    let services = sqlx::query!(
        r#"
        SELECT s.id, s.service_date, s.service_time, s.state,
               s.driver_id, s.vehicle_id,
               st.name AS service_type_name,
               COALESCE(e.name, 'Sin chofer') AS "driver_name!"
        FROM services s
        JOIN service_types st ON st.id = s.service_type_id
        LEFT JOIN employees e ON e.id = s.driver_id
        WHERE s.service_date <= $1
          AND s.state IN ('pending', 'assigned', 'in_progress')
        ORDER BY s.service_date, s.service_time, s.id
        "#,
        horizon
    )
    .fetch_all(pool)
    .await?;

    let mut items = Vec::new();

    for svc in services {
        let svc_date = from_time_date(svc.service_date);
        let delta = (svc_date - today).num_days();
        let detail = format!("{} · {}", svc.service_type_name, svc.driver_name);
        let href = format!("/services/{}", svc.id);
        let date_str = svc_date.to_string();
        let time_str = svc.service_time.to_string();

        if delta < 0 {
            let key = format!("overdue:{}", svc.id);
            items.push(NotificationItem {
                read: read_keys.contains(&key),
                key,
                title: "Servicio vencido".into(),
                body: format!("{} · {} · {}", detail, date_str, svc.state),
                when: "Vencido".into(),
                tone: "danger".into(),
                icon: "clock".into(),
                href,
                sort_rank: (0, date_str, time_str, 0),
            });
            continue;
        }

        let when = match delta {
            0 => "Hoy",
            1 => "Mañana",
            _ => "En 2 días",
        };

        let upcoming_key = format!("upcoming:{}", svc.id);
        items.push(NotificationItem {
            read: read_keys.contains(&upcoming_key),
            key: upcoming_key,
            title: format!("Servicio {}", when.to_lowercase()),
            body: detail,
            when: when.into(),
            tone: "info".into(),
            icon: "calendar".into(),
            href: href.clone(),
            sort_rank: (2, date_str.clone(), time_str.clone(), 1),
        });

        let mut missing = Vec::new();
        if svc.driver_id.is_none() {
            missing.push("chofer");
        }
        if svc.vehicle_id.is_none() {
            missing.push("vehículo");
        }
        if !missing.is_empty() {
            let unassigned_key = format!("unassigned:{}", svc.id);
            items.push(NotificationItem {
                read: read_keys.contains(&unassigned_key),
                key: unassigned_key,
                title: format!("Falta {}", missing.join(" y ")),
                body: format!("{} · {} · {}", svc.service_type_name, when, date_str),
                when: when.into(),
                tone: "warning".into(),
                icon: "users".into(),
                href,
                sort_rank: (1, date_str, time_str, 2),
            });
        }
    }

    items.sort_by(|a, b| a.sort_rank.cmp(&b.sort_rank));
    Ok(items)
}

pub async fn mark_read(pool: &PgPool, user_id: i32, keys: &[String]) -> Result<(), AppError> {
    for k in keys {
        let trimmed = k.trim();
        if trimmed.is_empty() {
            continue;
        }
        sqlx::query!(
            r#"
            INSERT INTO notification_reads (user_id, notif_key)
            VALUES ($1, $2)
            ON CONFLICT (user_id, notif_key) DO NOTHING
            "#,
            user_id,
            trimmed
        )
        .execute(pool)
        .await?;
    }
    Ok(())
}
