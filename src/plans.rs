use std::{collections::HashSet, io::Read};

use anyhow::{Context, Result, ensure};
use chrono::{Datelike, Weekday};
use chrono_tz::Tz;
use rust_decimal::Decimal;
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanConfig {
    pub usage: UsageSettings,
    pub plans: Vec<Plan>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageSettings {
    pub timezone: String,
    pub import_register_ids: Vec<String>,
    #[serde(default)]
    pub export_register_ids: Vec<String>,
}

impl UsageSettings {
    pub fn timezone(&self) -> Result<Tz> {
        self.timezone
            .parse::<Tz>()
            .with_context(|| format!("invalid IANA timezone {:?}", self.timezone))
    }

    pub fn validate(&self) -> Result<()> {
        self.timezone()?;
        ensure!(
            !self.import_register_ids.is_empty(),
            "usage.import_register_ids must contain at least one register ID"
        );
        let mut ids = HashSet::new();
        for id in self
            .import_register_ids
            .iter()
            .chain(&self.export_register_ids)
        {
            ensure!(!id.trim().is_empty(), "register IDs cannot be empty");
            ensure!(
                ids.insert(id),
                "register ID {id:?} is configured more than once"
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub name: String,
    pub daily_supply_charge: Decimal,
    #[serde(default)]
    pub solar_feed_in_rate: Decimal,
    #[serde(default)]
    pub discount_percent: Decimal,
    #[serde(default)]
    pub discount_applies_to: DiscountAppliesTo,
    pub usage_rates: Vec<UsageRate>,
}

#[derive(Debug, Clone, Copy, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DiscountAppliesTo {
    #[default]
    Usage,
    UsageAndSupply,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageRate {
    pub name: String,
    pub rate_per_kwh: Decimal,
    #[serde(default)]
    pub start: Option<String>,
    #[serde(default)]
    pub end: Option<String>,
    #[serde(default)]
    pub days: Option<Vec<String>>,
    #[serde(default)]
    pub months: Option<Vec<u8>>,
}

impl UsageRate {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.name.trim().is_empty(),
            "usage rate names cannot be empty"
        );
        ensure!(
            !self.rate_per_kwh.is_sign_negative(),
            "usage rate {:?} cannot be negative",
            self.name
        );
        ensure!(
            self.start.is_some() == self.end.is_some(),
            "usage rate {:?} must specify both start and end times",
            self.name
        );
        if let (Some(start), Some(end)) = (&self.start, &self.end) {
            let start = parse_minute(start, false)?;
            let end = parse_minute(end, true)?;
            ensure!(
                start < end,
                "usage rate {:?} must end after it starts; split overnight periods into two rates",
                self.name
            );
        }
        if let Some(days) = &self.days {
            ensure!(
                !days.is_empty(),
                "usage rate {:?} has an empty days list",
                self.name
            );
            for day in days {
                parse_weekday(day).with_context(|| {
                    format!("invalid weekday {day:?} in usage rate {:?}", self.name)
                })?;
            }
        }
        if let Some(months) = &self.months {
            ensure!(
                !months.is_empty() && months.iter().all(|month| (1..=12).contains(month)),
                "usage rate {:?} must use months from 1 to 12",
                self.name
            );
        }
        Ok(())
    }

    pub(crate) fn matches(&self, date: chrono::NaiveDate, minute: u32) -> Result<bool> {
        if self
            .months
            .as_ref()
            .is_some_and(|months| !months.contains(&(date.month() as u8)))
        {
            return Ok(false);
        }
        if let Some(days) = &self.days {
            let weekday = date.weekday();
            if !days
                .iter()
                .map(|day| parse_weekday(day))
                .collect::<Result<Vec<_>>>()?
                .contains(&weekday)
            {
                return Ok(false);
            }
        }
        match (&self.start, &self.end) {
            (Some(start), Some(end)) => {
                Ok(minute >= parse_minute(start, false)? && minute < parse_minute(end, true)?)
            }
            _ => Ok(true),
        }
    }
}

impl Plan {
    pub fn validate(&self) -> Result<()> {
        ensure!(!self.name.trim().is_empty(), "plan names cannot be empty");
        ensure!(
            !self.daily_supply_charge.is_sign_negative(),
            "plan {:?} has a negative daily supply charge",
            self.name
        );
        ensure!(
            !self.solar_feed_in_rate.is_sign_negative(),
            "plan {:?} has a negative solar feed-in rate",
            self.name
        );
        ensure!(
            self.discount_percent >= Decimal::ZERO && self.discount_percent <= Decimal::ONE_HUNDRED,
            "plan {:?} discount_percent must be between 0 and 100",
            self.name
        );
        ensure!(
            !self.usage_rates.is_empty(),
            "plan {:?} must define at least one usage rate",
            self.name
        );
        for rate in &self.usage_rates {
            rate.validate()
                .with_context(|| format!("invalid usage rate in plan {:?}", self.name))?;
        }
        Ok(())
    }
}

pub fn load_plans(reader: impl Read) -> Result<PlanConfig> {
    let mut source = String::new();
    let mut reader = reader;
    reader
        .read_to_string(&mut source)
        .context("reading TOML file")?;
    let config: PlanConfig = toml::from_str(&source).context("parsing TOML file")?;
    config.usage.validate()?;
    ensure!(
        !config.plans.is_empty(),
        "configuration must define at least one plan"
    );
    let mut names = HashSet::new();
    for plan in &config.plans {
        plan.validate()?;
        ensure!(
            names.insert(&plan.name),
            "plan name {:?} is duplicated",
            plan.name
        );
    }
    Ok(config)
}

fn parse_minute(value: &str, allow_24: bool) -> Result<u32> {
    if allow_24 && value == "24:00" {
        return Ok(1440);
    }
    let parts: Vec<_> = value.split(':').collect();
    ensure!(parts.len() == 2, "invalid time {value:?}; expected HH:MM");
    let hour = parts[0]
        .parse::<u32>()
        .with_context(|| format!("invalid time {value:?}"))?;
    let minute = parts[1]
        .parse::<u32>()
        .with_context(|| format!("invalid time {value:?}"))?;
    ensure!(
        hour < 24 && minute < 60,
        "invalid time {value:?}; expected a time from 00:00 to 23:59{}",
        if allow_24 { " or 24:00" } else { "" }
    );
    Ok(hour * 60 + minute)
}

fn parse_weekday(value: &str) -> Result<Weekday> {
    match value.to_ascii_lowercase().as_str() {
        "mon" | "monday" => Ok(Weekday::Mon),
        "tue" | "tues" | "tuesday" => Ok(Weekday::Tue),
        "wed" | "wednesday" => Ok(Weekday::Wed),
        "thu" | "thur" | "thurs" | "thursday" => Ok(Weekday::Thu),
        "fri" | "friday" => Ok(Weekday::Fri),
        "sat" | "saturday" => Ok(Weekday::Sat),
        "sun" | "sunday" => Ok(Weekday::Sun),
        _ => anyhow::bail!("unknown weekday {value:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plan_config_and_defaults_optional_rates() {
        let config = r#"
[usage]
timezone = "Australia/Sydney"
import_register_ids = ["B1"]

[[plans]]
name = "Flat"
daily_supply_charge = 1.10

[[plans.usage_rates]]
name = "anytime"
rate_per_kwh = 0.30
"#;
        let parsed = load_plans(config.as_bytes()).unwrap();
        assert_eq!(parsed.plans[0].solar_feed_in_rate, Decimal::ZERO);
        assert_eq!(
            parsed.plans[0].usage_rates[0].rate_per_kwh,
            Decimal::new(30, 2)
        );
    }

    #[test]
    fn rejects_invalid_time_windows() {
        let rate = UsageRate {
            name: "overnight".to_owned(),
            rate_per_kwh: Decimal::ONE,
            start: Some("22:00".to_owned()),
            end: Some("06:00".to_owned()),
            days: None,
            months: None,
        };
        assert!(
            rate.validate()
                .unwrap_err()
                .to_string()
                .contains("split overnight")
        );
    }

    #[test]
    fn rejects_unknown_configuration_fields() {
        let config = r#"
[usage]
timezone = "Australia/Sydney"
import_register_ids = ["B1"]
import_register_id = "B2"
"#;
        assert!(
            format!("{:#}", load_plans(config.as_bytes()).unwrap_err())
                .contains("unknown field `import_register_id`")
        );
    }
}
