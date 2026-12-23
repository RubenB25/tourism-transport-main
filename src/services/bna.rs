use chrono::{Local, NaiveDate};
use regex::Regex;
use rust_decimal::Decimal;
use scraper::{Html, Selector};
use sqlx::PgPool;
use std::str::FromStr;

use crate::{
    error::AppError,
    services::tariff::{from_time_date, to_time_date},
};

pub fn parse_bna_number(raw: &str) -> Option<Decimal> {
    let mut text = raw.trim().to_string();
    if text.is_empty() {
        return None;
    }
    if text.contains(',') && text.contains('.') {
        text = text.replace('.', "").replace(',', ".");
    } else if text.contains(',') {
        text = text.replace(',', ".");
    }
    Decimal::from_str(&text).ok().filter(|v| *v > Decimal::ZERO)
}

fn extract_bna_from_html(html: &str, rate_type: &str) -> Result<(NaiveDate, Decimal), AppError> {
    let document = Html::parse_document(html);
    let table_sel = Selector::parse("table").unwrap();
    let tr_sel = Selector::parse("tr").unwrap();
    let td_sel = Selector::parse("td").unwrap();

    let table = document
        .select(&table_sel)
        .find(|t| t.text().collect::<String>().contains("Dolar U.S.A"))
        .ok_or_else(|| AppError::External("No se encontró la tabla de cotizaciones del BNA".into()))?;

    let table_text: String = table.text().collect::<Vec<_>>().join(" ");
    let date_re = Regex::new(r"(\d{2})/(\d{2})/(\d{4})").unwrap();
    let caps = date_re
        .captures(&table_text)
        .ok_or_else(|| AppError::External("No se encontró la fecha de cotización en el BNA".into()))?;

    let iso_date = format!("{}-{}-{}", &caps[3], &caps[2], &caps[1]);
    let rate_date = NaiveDate::parse_from_str(&iso_date, "%Y-%m-%d")
        .map_err(|_| AppError::External(format!("Fecha BNA inválida: {iso_date}")))?;

    let row = table
        .select(&tr_sel)
        .find(|tr| tr.text().collect::<String>().contains("Dolar U.S.A"))
        .ok_or_else(|| AppError::External("No se encontró la fila Dolar U.S.A en BNA".into()))?;

    let cells: Vec<String> = row
        .select(&td_sel)
        .map(|td| td.text().collect::<String>().trim().to_string())
        .collect();

    if cells.len() < 3 {
        return Err(AppError::External("Columnas insuficientes en tabla BNA".into()));
    }

    let raw_val = if rate_type.eq_ignore_ascii_case("compra") {
        &cells[1]
    } else {
        &cells[2]
    };

    let usd_to_ars = parse_bna_number(raw_val)
        .ok_or_else(|| AppError::External(format!("Cotización inválida del BNA: {raw_val}")))?;

    Ok((rate_date, usd_to_ars))
}

pub async fn update_bna_rate(pool: &PgPool, rate_type: &str) -> Result<(NaiveDate, Decimal), AppError> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .user_agent("Mozilla/5.0 (compatible; TourismTransportBot/1.0)")
        .build()
        .map_err(|e| AppError::External(format!("Error creando cliente HTTP: {e}")))?;

    let html = client
        .get("https://bna.com.ar")
        .send()
        .await
        .map_err(|e| AppError::External(format!("No se pudo consultar el BNA: {e}")))?
        .text()
        .await
        .map_err(|e| AppError::External(format!("Error leyendo respuesta BNA: {e}")))?;

    let (rate_date, usd_to_ars) = extract_bna_from_html(&html, rate_type)?;

    let t_rate_date = to_time_date(rate_date);
    sqlx::query!(
        r#"
        INSERT INTO currency_rates (rate_date, usd_to_ars, source)
        VALUES ($1, $2, 'BNA')
        ON CONFLICT (rate_date)
        DO UPDATE SET usd_to_ars = EXCLUDED.usd_to_ars, source = 'BNA'
        "#,
        t_rate_date,
        usd_to_ars
    )
    .execute(pool)
    .await?;

    Ok((rate_date, usd_to_ars))
}

pub async fn get_rate_for_date(
    pool: &PgPool,
    target_date: NaiveDate,
) -> Result<(NaiveDate, Decimal, String), AppError> {
    let t_target = to_time_date(target_date);
    let row = sqlx::query!(
        r#"
        SELECT rate_date, usd_to_ars, source
        FROM currency_rates
        WHERE rate_date <= $1
        ORDER BY rate_date DESC, id DESC
        LIMIT 1
        "#,
        t_target
    )
    .fetch_optional(pool)
    .await?;

    let Some(r) = row else {
        return Err(AppError::Validation(format!(
            "No hay cotización cargada para {}. Cargala manualmente o ejecutá la actualización BNA.",
            target_date
        )));
    };

    Ok((from_time_date(r.rate_date), r.usd_to_ars, r.source))
}

pub async fn convert_amount(
    pool: &PgPool,
    amount: Decimal,
    from_currency: &str,
    to_currency: &str,
    date: Option<NaiveDate>,
) -> Result<(Decimal, Decimal, NaiveDate, String), AppError> {
    let rate_date = date.unwrap_or_else(|| Local::now().date_naive());
    let (found_date, usd_to_ars, source) = get_rate_for_date(pool, rate_date).await?;

    if from_currency == to_currency {
        return Ok((amount, Decimal::ONE, found_date, source));
    }

    let (converted, used_rate) = match (from_currency, to_currency) {
        ("USD", "ARS") => ((amount * usd_to_ars).round_dp(2), usd_to_ars),
        ("ARS", "USD") => {
            let inv = (Decimal::ONE / usd_to_ars).round_dp(6);
            ((amount / usd_to_ars).round_dp(2), inv)
        }
        _ => return Err(AppError::Validation("Par de monedas no soportado".into())),
    };

    Ok((converted, used_rate, found_date, source))
}
