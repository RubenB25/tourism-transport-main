use chrono::{NaiveDate, NaiveDateTime};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Location {
    pub id: i32,
    pub name: String,
    pub loc_type: String,
    pub zone: Option<String>,
    pub address: Option<String>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Route {
    pub id: i32,
    pub origin_id: i32,
    pub destination_id: i32,
    pub distance_km: Decimal,
    pub estimated_duration: Decimal,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ServiceType {
    pub id: i32,
    pub code: String,
    pub name: String,
    pub category: String,
    pub estimated_duration: Decimal,
    pub color: i32,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Season {
    pub id: i32,
    pub name: String,
    pub date_from: Option<NaiveDate>,
    pub date_to: Option<NaiveDate>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Agency {
    pub id: i32,
    pub name: String,
    pub phone: Option<String>,
    pub email: Option<String>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Group {
    pub id: i32,
    pub name: String,
    pub agency_id: Option<i32>,
    pub passenger_count: i32,
    pub leader: Option<String>,
    pub notes: Option<String>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Employee {
    pub id: i32,
    pub name: String,
    pub job_role: String,
    pub mobile_phone: Option<String>,
    pub work_email: Option<String>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Vehicle {
    pub id: i32,
    pub license_plate: String,
    pub model_name: String,
    pub vin_sn: Option<String>,
    pub capacity: i32,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct DriverTariff {
    pub id: i32,
    pub driver_id: i32,
    pub service_type_id: Option<i32>,
    pub from_km: Decimal,
    pub to_km: Decimal,
    pub base_amount: Decimal,
    pub per_km_amount: Decimal,
    pub per_passenger_amount: Decimal,
    pub currency: String,
    pub active: bool,
}

impl DriverTariff {
    pub fn cost_for(&self, distance_km: Decimal, passenger_count: i32) -> Decimal {
        let pax = Decimal::from(passenger_count.max(0));
        self.base_amount + (self.per_km_amount * distance_km) + (self.per_passenger_amount * pax)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Booking {
    pub id: i32,
    pub code: String,
    pub agency_id: Option<i32>,
    pub group_id: Option<i32>,
    pub season_id: Option<i32>,
    pub booking_date: NaiveDate,
    pub responsible_id: Option<i32>,
    pub state: String,
    pub notes: Option<String>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Service {
    pub id: i32,
    pub booking_id: i32,
    pub sequence: i32,
    pub service_date: NaiveDate,
    pub service_time: Decimal,
    pub start_datetime: NaiveDateTime,
    pub end_datetime: NaiveDateTime,
    pub service_type_id: i32,
    pub origin_id: i32,
    pub destination_id: Option<i32>,
    pub route_id: Option<i32>,
    pub distance_km: Decimal,
    pub flight: Option<String>,
    pub passenger_count: i32,
    pub driver_id: Option<i32>,
    pub guide_id: Option<i32>,
    pub vehicle_id: Option<i32>,
    pub source_vehicle: Option<String>,
    pub is_imported: bool,
    pub state: String,
    pub amount: Decimal,
    pub currency: String,
    pub target_currency: String,
    pub converted_amount: Decimal,
    pub used_rate: Decimal,
    pub rate_date: Option<NaiveDate>,
    pub rate_source: Option<String>,
    pub converted: bool,
    pub notes: Option<String>,
}
