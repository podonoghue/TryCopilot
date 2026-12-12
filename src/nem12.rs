use std::{collections::HashSet, io::Read, str::FromStr};

use anyhow::{Context, Result, ensure};
use chrono::NaiveDate;
use rust_decimal::Decimal;

#[derive(Debug, Clone)]
pub struct UsageInterval {
    pub date: NaiveDate,
    pub index: usize,
    pub register_id: String,
    pub kwh: Decimal,
}

#[derive(Debug, Clone)]
pub struct UsageData {
    pub interval_minutes: u32,
    pub intervals: Vec<UsageInterval>,
}

pub fn load_usage(reader: impl Read) -> Result<UsageData> {
    let mut csv = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(reader);
    let mut current_register: Option<String> = None;
    let mut interval_minutes = None;
    let mut intervals = Vec::new();
    let mut seen = HashSet::new();

    for (row_index, record) in csv.records().enumerate() {
        let record = record.with_context(|| format!("invalid CSV row {}", row_index + 1))?;
        let record_type = record.get(0).unwrap_or_default();
        match record_type {
            "200" => {
                let register_id = required_field(&record, 3, row_index, "register ID")?;
                let unit = required_field(&record, 7, row_index, "unit of measure")?;
                ensure!(
                    unit.eq_ignore_ascii_case("KWH"),
                    "CSV row {} uses unsupported unit {unit:?}; only KWH is supported",
                    row_index + 1
                );
                let minutes = required_field(&record, 8, row_index, "interval length")?
                    .parse::<u32>()
                    .with_context(|| {
                        format!("invalid interval length on CSV row {}", row_index + 1)
                    })?;
                ensure!(
                    minutes > 0 && 1440 % minutes == 0,
                    "CSV row {} has unsupported interval length {minutes}",
                    row_index + 1
                );
                if let Some(previous) = interval_minutes {
                    ensure!(
                        previous == minutes,
                        "CSV row {} changes the interval length from {previous} to {minutes} minutes",
                        row_index + 1
                    );
                } else {
                    interval_minutes = Some(minutes);
                }
                current_register = Some(register_id.to_owned());
            }
            "300" => {
                let register_id = current_register.as_deref().with_context(|| {
                    format!(
                        "CSV row {} has interval data before a 200 record",
                        row_index + 1
                    )
                })?;
                let date_text = required_field(&record, 1, row_index, "interval date")?;
                let date = NaiveDate::parse_from_str(date_text, "%Y%m%d")
                    .with_context(|| format!("invalid date on CSV row {}", row_index + 1))?;
                ensure!(
                    record.len() >= 7,
                    "CSV row {} is missing NEM12 quality fields",
                    row_index + 1
                );
                let data_end = record.len() - 4;
                ensure!(
                    data_end > 2,
                    "CSV row {} contains no interval values",
                    row_index + 1
                );
                for (index, value) in record.iter().take(data_end).skip(2).enumerate() {
                    let kwh = Decimal::from_str(value).with_context(|| {
                        format!(
                            "invalid interval value {} on CSV row {}",
                            index + 1,
                            row_index + 1
                        )
                    })?;
                    ensure!(
                        !kwh.is_sign_negative(),
                        "CSV row {} contains a negative interval value; configure exports as a separate positive-valued register stream",
                        row_index + 1
                    );
                    ensure!(
                        seen.insert((date, index, register_id.to_owned())),
                        "CSV row {} duplicates interval {} for register {register_id:?} on {date}",
                        row_index + 1,
                        index + 1
                    );
                    intervals.push(UsageInterval {
                        date,
                        index,
                        register_id: register_id.to_owned(),
                        kwh,
                    });
                }
            }
            _ => {}
        }
    }

    let interval_minutes = interval_minutes.context("NEM12 file contains no 200 records")?;
    ensure!(
        !intervals.is_empty(),
        "NEM12 file contains no 300 interval records"
    );
    Ok(UsageData {
        interval_minutes,
        intervals,
    })
}

fn required_field<'a>(
    record: &'a csv::StringRecord,
    index: usize,
    row_index: usize,
    description: &str,
) -> Result<&'a str> {
    let value = record
        .get(index)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .with_context(|| format!("CSV row {} is missing {description}", row_index + 1))?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_interval_values_under_the_current_register() {
        let csv = "200,example,B1E1,B1,B1,,975096,KWH,30\n\
                   300,20250901,0.125,0.250,A,,,20250902012106\n";
        let data = load_usage(csv.as_bytes()).unwrap();

        assert_eq!(data.interval_minutes, 30);
        assert_eq!(data.intervals.len(), 2);
        assert_eq!(data.intervals[0].register_id, "B1");
        assert_eq!(data.intervals[0].kwh, Decimal::new(125, 3));
        assert_eq!(data.intervals[1].index, 1);
    }

    #[test]
    fn rejects_rows_with_unsupported_units() {
        let csv = "200,example,B1E1,B1,B1,,975096,WH,30\n";
        let error = load_usage(csv.as_bytes()).unwrap_err();
        assert!(error.to_string().contains("only KWH is supported"));
    }

    #[test]
    fn rejects_duplicate_interval_rows_for_a_register() {
        let csv = "200,example,B1E1,B1,B1,,975096,KWH,30\n\
                   300,20250901,0.125,A,,,20250902012106\n\
                   300,20250901,0.250,A,,,20250902012106\n";
        let error = load_usage(csv.as_bytes()).unwrap_err();
        assert!(format!("{error:#}").contains("duplicates interval"));
    }
}
