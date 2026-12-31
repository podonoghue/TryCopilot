# Electricity Plan Compare

A local Rust command-line tool that compares Australian electricity plans using NEM12 interval data. It reads your usage CSV and a TOML file of plan rates, then ranks estimated costs in AUD. The tool does not upload or retain usage files.

## Requirements

- Rust and Cargo
- A NEM12 CSV export with interval values in kWh
- Register IDs for the import and export streams in that file

## Configure plans

Create a `plans.toml` file. Times are local to the configured IANA timezone; intervals use a start-inclusive, end-exclusive schedule. A rate with no `start`/`end` applies all day. Optional `days` and `months` constrain the rate; rates must cover every imported interval exactly once.

```toml
[usage]
timezone = "Australia/Sydney" # Tariff's local timezone, including daylight saving
import_register_ids = ["B1"]
export_register_ids = ["E1"]

[[plans]]
name = "Example plan"
daily_supply_charge = 1.10
solar_feed_in_rate = 0.05
discount_percent = 10
discount_applies_to = "usage"

[[plans.usage_rates]]
name = "Weekday peak"
rate_per_kwh = 0.42
start = "15:00"
end = "21:00"
days = ["Mon", "Tue", "Wed", "Thu", "Fri"]

[[plans.usage_rates]]
name = "All other usage"
rate_per_kwh = 0.28
start = "00:00"
end = "15:00"
days = ["Mon", "Tue", "Wed", "Thu", "Fri"]

[[plans.usage_rates]]
name = "Weekday off-peak"
rate_per_kwh = 0.28
start = "21:00"
end = "24:00"
days = ["Mon", "Tue", "Wed", "Thu", "Fri"]

[[plans.usage_rates]]
name = "Weekend"
rate_per_kwh = 0.28
days = ["Sat", "Sun"]
```

All monetary rates are AUD and should be entered on the same GST basis as the plan charges you want to compare; the tool does not add tax. `discount_applies_to` is either `"usage"` or `"usage_and_supply"`. The configured percentage discount is assumed to apply for the entire observed period. A solar feed-in rate is applied to positive values from the configured export registers. Import and export register IDs must not overlap. The `register_id` is the fourth field (column D) of each NEM12 `200` record. Check your file's `200` records to identify the IDs to configure.

This version supports time-, weekday-, and month-based usage rates, daily supply charges, percentage discounts, and solar feed-in credits. Public-holiday rules, demand charges, and controlled-load rates are not modeled. Usage dates and interval slots are interpreted in fixed Australian Eastern Standard Time (AEST, UTC+10), with no daylight-saving shift: each selected register must have a complete standard-day set of readings (48 for 30-minute intervals). Each interval is converted to the configured tariff timezone before matching its time, weekday, or month. This means the app accounts for the DST clock changes in `Australia/Sydney` plans, including the repeated local hour when daylight saving ends. The report's observed-day count remains based on the usage-file dates.

## Compare

```sh
cargo run --release -- --usage usage.csv --plans plans.toml
```

The report includes the cost over the dates represented in the file and an annualized estimate, sorted from lowest to highest annualized cost. Annualization scales the observed period's net cost to 365 days and assumes the same usage profile repeats throughout the year; seasonal changes in usage are not predicted.

## Development

```sh
cargo test
cargo run -- --help
```
