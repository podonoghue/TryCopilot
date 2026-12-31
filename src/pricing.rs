use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{Context, Result, ensure};
use chrono::{FixedOffset, NaiveDate, NaiveDateTime, TimeZone, Timelike};
use rust_decimal::Decimal;

use crate::{Plan, PlanConfig, UsageData};

#[derive(Debug, Clone)]
pub struct PlanResult {
    pub name: String,
    pub period_cost: Decimal,
    pub annualized_cost: Decimal,
}

pub fn compare(usage: &UsageData, config: &PlanConfig) -> Result<Vec<PlanResult>> {
    config.usage.validate()?;
    ensure!(
        usage.interval_minutes > 0 && 1440 % usage.interval_minutes == 0,
        "usage interval length must be a positive divisor of 1440 minutes"
    );
    let timezone = config.usage.timezone()?;
    let import_registers: BTreeSet<_> = config.usage.import_register_ids.iter().cloned().collect();
    let export_registers: BTreeSet<_> = config.usage.export_register_ids.iter().cloned().collect();
    let selected_registers: BTreeSet<_> = import_registers.union(&export_registers).collect();
    let mut by_day_register: HashMap<(&str, NaiveDate), Vec<_>> = HashMap::new();
    for interval in &usage.intervals {
        if selected_registers.contains(&interval.register_id) {
            by_day_register
                .entry((&interval.register_id, interval.date))
                .or_default()
                .push(interval);
        }
    }
    ensure!(
        !by_day_register.is_empty(),
        "none of the configured register IDs were found in the NEM12 file"
    );
    let first_usage_date = by_day_register.keys().map(|(_, date)| *date).min().unwrap();
    let last_usage_date = by_day_register.keys().map(|(_, date)| *date).max().unwrap();

    let mut daily_values: BTreeMap<NaiveDate, Vec<(NaiveDateTime, Decimal, bool)>> =
        BTreeMap::new();
    let standard_offset = FixedOffset::east_opt(10 * 60 * 60)
        .context("invalid Australian Eastern Standard Time offset")?;
    for ((register_id, date), intervals) in by_day_register {
        let local_start = date
            .and_hms_opt(0, 0, 0)
            .context("invalid date at midnight")?;
        let expected = (1440 / usage.interval_minutes) as usize;
        ensure!(
            intervals.len() == expected,
            "register {register_id:?} on {date} has {} interval values; expected {expected} for a fixed-standard-time usage day",
            intervals.len()
        );
        ensure!(
            intervals.iter().all(|interval| interval.index < expected),
            "register {register_id:?} on {date} has an interval outside the fixed-standard-time day"
        );
        let start = standard_offset
            .from_local_datetime(&local_start)
            .single()
            .with_context(|| format!("cannot resolve midnight on {date} in fixed AEST"))?
            .with_timezone(&chrono::Utc);
        for interval in intervals {
            let utc_time = start
                + chrono::Duration::minutes(
                    (interval.index as u32 * usage.interval_minutes) as i64,
                );
            let local_time = utc_time.with_timezone(&timezone).naive_local();
            let is_export = export_registers.contains(register_id);
            daily_values.entry(local_time.date()).or_default().push((
                local_time,
                interval.kwh,
                is_export,
            ));
        }
    }

    ensure!(
        !daily_values.is_empty(),
        "no selected usage intervals were found"
    );
    let observed_days = (last_usage_date - first_usage_date).num_days() + 1;
    ensure!(observed_days > 0, "usage date range is invalid");

    let mut results = config
        .plans
        .iter()
        .map(|plan| calculate(plan, &daily_values, observed_days))
        .collect::<Result<Vec<_>>>()?;
    results.sort_by_key(|result| result.annualized_cost);
    Ok(results)
}

fn calculate(
    plan: &Plan,
    daily_values: &BTreeMap<NaiveDate, Vec<(NaiveDateTime, Decimal, bool)>>,
    observed_days: i64,
) -> Result<PlanResult> {
    let mut usage_charges = Decimal::ZERO;
    let mut export_credits = Decimal::ZERO;
    for (date, intervals) in daily_values {
        for (local_time, kwh, is_export) in intervals {
            if *is_export {
                export_credits += *kwh * plan.solar_feed_in_rate;
                continue;
            }
            let minute = local_time.hour() * 60 + local_time.minute();
            let matching = plan
                .usage_rates
                .iter()
                .filter_map(|rate| match rate.matches(*date, minute) {
                    Ok(true) => Some(Ok(rate)),
                    Ok(false) => None,
                    Err(error) => Some(Err(error)),
                })
                .collect::<Result<Vec<_>>>()?;
            ensure!(
                matching.len() == 1,
                "plan {:?} has {} usage rates matching {} at {}; expected exactly one",
                plan.name,
                matching.len(),
                date,
                local_time.format("%H:%M")
            );
            usage_charges += *kwh * matching[0].rate_per_kwh;
        }
    }

    let supply_charges = plan.daily_supply_charge * Decimal::from(observed_days);
    let discount_base = match plan.discount_applies_to {
        crate::DiscountAppliesTo::Usage => usage_charges,
        crate::DiscountAppliesTo::UsageAndSupply => usage_charges + supply_charges,
    };
    let discount = discount_base * plan.discount_percent / Decimal::ONE_HUNDRED;
    let period_cost = usage_charges + supply_charges - discount - export_credits;
    let annualized_cost = period_cost * Decimal::from(365) / Decimal::from(observed_days);
    Ok(PlanResult {
        name: plan.name.clone(),
        period_cost,
        annualized_cost,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DiscountAppliesTo, UsageInterval, UsageRate, UsageSettings};

    fn interval(date: &str, index: usize, register_id: &str, value: &str) -> UsageInterval {
        UsageInterval {
            date: NaiveDate::parse_from_str(date, "%Y-%m-%d").unwrap(),
            index,
            register_id: register_id.to_owned(),
            kwh: value.parse().unwrap(),
        }
    }

    #[test]
    fn applies_time_rates_discounts_supply_and_solar_credit() {
        let mut intervals = Vec::new();
        for index in 0..48 {
            let import = if index < 2 { "1.0" } else { "0" };
            let export = if index < 2 { "0.5" } else { "0" };
            intervals.push(interval("2025-01-01", index, "B1", import));
            intervals.push(interval("2025-01-01", index, "E1", export));
        }
        let usage = UsageData {
            interval_minutes: 30,
            intervals,
        };
        let config = PlanConfig {
            usage: UsageSettings {
                timezone: "Australia/Brisbane".to_owned(),
                import_register_ids: vec!["B1".to_owned()],
                export_register_ids: vec!["E1".to_owned()],
            },
            plans: vec![Plan {
                name: "Test".to_owned(),
                daily_supply_charge: "1.00".parse().unwrap(),
                solar_feed_in_rate: "0.05".parse().unwrap(),
                discount_percent: "10".parse().unwrap(),
                discount_applies_to: DiscountAppliesTo::UsageAndSupply,
                usage_rates: vec![
                    UsageRate {
                        name: "midnight".to_owned(),
                        rate_per_kwh: "0.20".parse().unwrap(),
                        start: Some("00:00".to_owned()),
                        end: Some("00:30".to_owned()),
                        days: None,
                        months: None,
                    },
                    UsageRate {
                        name: "rest of day".to_owned(),
                        rate_per_kwh: "0.30".parse().unwrap(),
                        start: Some("00:30".to_owned()),
                        end: Some("24:00".to_owned()),
                        days: None,
                        months: None,
                    },
                ],
            }],
        };

        let result = compare(&usage, &config).unwrap().remove(0);
        // (0.50 usage + 1.00 supply) - 10% discount - 0.05 export credit.
        assert_eq!(result.period_cost, "1.30".parse::<Decimal>().unwrap());
        assert_eq!(result.annualized_cost, "474.50".parse::<Decimal>().unwrap());
    }

    #[test]
    fn calculates_fixed_standard_time_intervals_for_a_daylight_saving_date() {
        let mut intervals = Vec::new();
        for index in 0..48 {
            intervals.push(interval("2025-10-05", index, "B1", "0.1"));
        }
        let usage = UsageData {
            interval_minutes: 30,
            intervals,
        };
        let config = PlanConfig {
            usage: UsageSettings {
                timezone: "Australia/Sydney".to_owned(),
                import_register_ids: vec!["B1".to_owned()],
                export_register_ids: vec![],
            },
            plans: vec![Plan {
                name: "Flat".to_owned(),
                daily_supply_charge: Decimal::ZERO,
                solar_feed_in_rate: Decimal::ZERO,
                discount_percent: Decimal::ZERO,
                discount_applies_to: DiscountAppliesTo::Usage,
                usage_rates: vec![UsageRate {
                    name: "all day".to_owned(),
                    rate_per_kwh: Decimal::ONE,
                    start: None,
                    end: None,
                    days: None,
                    months: None,
                }],
            }],
        };

        assert!(compare(&usage, &config).is_ok());
    }

    #[test]
    fn prices_fixed_aest_intervals_in_the_daylight_aware_tariff_timezone() {
        let config = PlanConfig {
            usage: UsageSettings {
                timezone: "Australia/Sydney".to_owned(),
                import_register_ids: vec!["B1".to_owned()],
                export_register_ids: vec![],
            },
            plans: vec![Plan {
                name: "DST schedule".to_owned(),
                daily_supply_charge: Decimal::ZERO,
                solar_feed_in_rate: Decimal::ZERO,
                discount_percent: Decimal::ZERO,
                discount_applies_to: DiscountAppliesTo::Usage,
                usage_rates: vec![
                    UsageRate {
                        name: "Sunday early".to_owned(),
                        rate_per_kwh: Decimal::ONE,
                        start: Some("00:00".to_owned()),
                        end: Some("02:00".to_owned()),
                        days: Some(vec!["Sun".to_owned()]),
                        months: None,
                    },
                    UsageRate {
                        name: "Sunday transition hour".to_owned(),
                        rate_per_kwh: "2".parse().unwrap(),
                        start: Some("02:00".to_owned()),
                        end: Some("03:00".to_owned()),
                        days: Some(vec!["Sun".to_owned()]),
                        months: None,
                    },
                    UsageRate {
                        name: "Sunday daytime".to_owned(),
                        rate_per_kwh: "3".parse().unwrap(),
                        start: Some("03:00".to_owned()),
                        end: Some("24:00".to_owned()),
                        days: Some(vec!["Sun".to_owned()]),
                        months: None,
                    },
                    UsageRate {
                        name: "Monday first hour".to_owned(),
                        rate_per_kwh: "4".parse().unwrap(),
                        start: Some("00:00".to_owned()),
                        end: Some("01:00".to_owned()),
                        days: Some(vec!["Mon".to_owned()]),
                        months: None,
                    },
                    UsageRate {
                        name: "Monday rest".to_owned(),
                        rate_per_kwh: "5".parse().unwrap(),
                        start: Some("01:00".to_owned()),
                        end: Some("24:00".to_owned()),
                        days: Some(vec!["Mon".to_owned()]),
                        months: None,
                    },
                ],
            }],
        };

        for (date, expected_cost) in [("2026-10-04", "138"), ("2026-04-05", "136")] {
            let usage = UsageData {
                interval_minutes: 30,
                intervals: (0..48)
                    .map(|index| interval(date, index, "B1", "1"))
                    .collect(),
            };
            let result = compare(&usage, &config).unwrap().remove(0);
            assert_eq!(
                result.period_cost,
                expected_cost.parse::<Decimal>().unwrap()
            );
        }
    }

    #[test]
    fn accepts_fixed_width_records_on_both_daylight_saving_transitions() {
        let intervals = ["2026-04-05", "2026-10-04"]
            .into_iter()
            .flat_map(|date| (0..48).map(move |index| interval(date, index, "B1", "0.1")))
            .collect();
        let usage = UsageData {
            interval_minutes: 30,
            intervals,
        };
        let config = PlanConfig {
            usage: UsageSettings {
                timezone: "Australia/Sydney".to_owned(),
                import_register_ids: vec!["B1".to_owned()],
                export_register_ids: vec![],
            },
            plans: vec![Plan {
                name: "Flat".to_owned(),
                daily_supply_charge: Decimal::ZERO,
                solar_feed_in_rate: Decimal::ZERO,
                discount_percent: Decimal::ZERO,
                discount_applies_to: DiscountAppliesTo::Usage,
                usage_rates: vec![UsageRate {
                    name: "all day".to_owned(),
                    rate_per_kwh: Decimal::ONE,
                    start: None,
                    end: None,
                    days: None,
                    months: None,
                }],
            }],
        };

        let result = compare(&usage, &config).unwrap().remove(0);
        assert_eq!(result.period_cost, "9.6".parse::<Decimal>().unwrap());
    }

    #[test]
    fn rejects_uncovered_intervals() {
        let usage = UsageData {
            interval_minutes: 30,
            intervals: (0..48)
                .map(|index| interval("2025-01-01", index, "B1", "0.1"))
                .collect(),
        };
        let config = PlanConfig {
            usage: UsageSettings {
                timezone: "Australia/Brisbane".to_owned(),
                import_register_ids: vec!["B1".to_owned()],
                export_register_ids: vec![],
            },
            plans: vec![Plan {
                name: "Peak only".to_owned(),
                daily_supply_charge: Decimal::ZERO,
                solar_feed_in_rate: Decimal::ZERO,
                discount_percent: Decimal::ZERO,
                discount_applies_to: DiscountAppliesTo::Usage,
                usage_rates: vec![UsageRate {
                    name: "peak".to_owned(),
                    rate_per_kwh: Decimal::ONE,
                    start: Some("09:00".to_owned()),
                    end: Some("17:00".to_owned()),
                    days: None,
                    months: None,
                }],
            }],
        };

        assert!(
            compare(&usage, &config)
                .unwrap_err()
                .to_string()
                .contains("expected exactly one")
        );
    }
}
