use std::collections::HashMap;
use std::io::{self, Write};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::Value;
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};

use crate::native::{self, NativeFailure};
use crate::store::{Profile, ProfileSource, QuotaMeasurement, Registry, Store};

const QUOTA_SCAN_BUDGET: Duration = Duration::from_secs(10);
const USAGE_TIMEOUT: Duration = Duration::from_secs(10);

pub fn list(store: &Store) -> Result<()> {
    let registry = store.read()?;
    if registry.profiles().is_empty() {
        println!("No profiles are registered. Sign in with `command agy`, then run `agyswap add`.");
    }
    let mut measurements = HashMap::new();
    for (index, profile) in registry.profiles().iter().enumerate() {
        let name = &profile.name;
        let active = if registry.active() == Some(name) {
            " (active)"
        } else {
            ""
        };
        let disabled = if profile.enabled { "" } else { " (disabled)" };
        let number = index + 1;
        match &profile.source {
            ProfileSource::Isolated => println!("{number}: {name}{active}{disabled}"),
            ProfileSource::Linked => {
                println!("{number}: {name}{active}{disabled} (linked to plain agy)");
            }
            ProfileSource::Saved { email } => {
                println!("{number}: {email} [{name}]{active}{disabled}");
            }
        }

        let observed_ms = epoch_ms();
        let usage = list_usage(store, profile);
        let current = store.read().ok();
        let matching = current
            .as_ref()
            .and_then(|registry| registry.resolve(Some(name)).ok())
            .filter(|current| current.same_auth(profile));
        let result = match usage {
            Ok(_) if current.is_some() && matching.is_none() => Err(ListProblem::Changed),
            Ok(usage) => print_usage(&usage)?.ok_or(ListProblem::Unmeasured),
            Err(problem) => Err(problem),
        };
        match result {
            Ok(remaining) => {
                // The old plain-AGY link can change accounts outside the wrapper.
                if profile.source != ProfileSource::Linked
                    && let Some(observed_ms) = observed_ms
                {
                    let measurement = QuotaMeasurement {
                        observed_ms,
                        remaining,
                    };
                    measurements.insert(name.as_str(), (profile, measurement));
                }
            }
            Err(problem) => {
                match problem {
                    ListProblem::SignIn => match &profile.source {
                        ProfileSource::Isolated => println!(
                            "  Quota unavailable (re-login required). Select it with `agyswap use {number}`, then sign in with `agy`."
                        ),
                        ProfileSource::Linked => {
                            println!("  Quota unavailable (re-login required). Run `command agy`.")
                        }
                        ProfileSource::Saved { .. } => println!(
                            "  Quota unavailable (re-login required). Sign in with `command agy`, then run `agyswap add`."
                        ),
                    },
                    ListProblem::Busy => {
                        println!("  Quota unavailable (busy with another agy invocation)")
                    }
                    ListProblem::Timeout => println!("  Quota unavailable (agy usage timed out)"),
                    ListProblem::Unmeasured => {
                        println!("  Quota unavailable (no measured quota buckets)")
                    }
                    ListProblem::Changed => {
                        println!("  Quota unavailable (profile sign-in changed during listing)")
                    }
                    ListProblem::Unavailable => println!("  Quota unavailable"),
                }
                if profile.source != ProfileSource::Linked
                    && let Some(last) = matching.and_then(|profile| profile.last_quota)
                {
                    let now = epoch_ms().unwrap_or(last.observed_ms);
                    let age = elapsed_label(now.saturating_sub(last.observed_ms) / 1_000);
                    let remaining = last.remaining * 100.0;
                    println!(
                        "  Last seen: {remaining:.1}% remaining (lowest measured bucket, {age} ago)"
                    );
                }
            }
        }
    }
    store.remember_quota(&measurements);
    Ok(())
}

fn sign_in_required(detail: &[u8]) -> bool {
    let detail = String::from_utf8_lossy(detail).to_ascii_lowercase();
    [
        "sign in",
        "signed out",
        "log in",
        "login required",
        "login is required",
        "not authenticated",
        "not logged in",
        "unauthenticated",
        "invalid_grant",
    ]
    .into_iter()
    .any(|reason| detail.contains(reason))
}

fn epoch_ms() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis()
        .try_into()
        .ok()
}

fn elapsed_label(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3_600 => format!("{}m", seconds / 60),
        3_600..86_400 => format!("{}h", seconds / 3_600),
        _ => format!("{}d", seconds / 86_400),
    }
}

struct ListRow<'a> {
    bucket: &'a Bucket,
    title: &'a str,
    detail: Option<&'a str>,
    width: usize,
    tenths: u16,
}

fn print_usage(usage: &Usage) -> io::Result<Option<f64>> {
    let mut stdout = io::stdout().lock();
    let now = OffsetDateTime::now_utc();
    let local_now = UtcOffset::local_offset_at(now)
        .ok()
        .and_then(|offset| now.checked_to_offset(offset));
    let mut minimum: Option<f64> = None;
    let mut rows = Vec::new();
    let grouped = usage.groups.len() > 1;
    let indent = if grouped { "    " } else { "  " };
    for (index, group) in usage.groups.iter().enumerate() {
        rows.clear();
        for bucket in group.buckets.iter().filter(|bucket| !bucket.disabled) {
            let Some(remaining) = bucket.remaining() else {
                continue;
            };
            minimum = Some(minimum.map_or(remaining, |last| last.min(remaining)));
            let title = match label(&bucket.window) {
                Some(window) if window.eq_ignore_ascii_case("weekly") => "7d",
                Some(window) => window,
                None => label(&bucket.name)
                    .or_else(|| label(&bucket.id))
                    .unwrap_or("Quota"),
            };
            rows.push(ListRow {
                bucket,
                title,
                detail: None,
                width: title.chars().count(),
                tenths: (remaining * 1_000.0).round() as u16,
            });
        }
        if rows.is_empty() {
            continue;
        }
        rows.sort_by_key(|row| match row.title {
            "5h" => (0, row.title),
            "7d" => (1, row.title),
            title => (2, title),
        });

        if grouped {
            match label(&group.name) {
                Some("Gemini Models") => writeln!(stdout, "  Gemini")?,
                Some("Claude and GPT models") => writeln!(stdout, "  Claude/GPT")?,
                Some(name) => writeln!(stdout, "  {name}")?,
                None => writeln!(stdout, "  Group {}", index + 1)?,
            }
        }

        let mut label_width = 0;
        let mut percent_width = 3;
        for index in 0..rows.len() {
            let title = rows[index].title;
            let repeated = (index > 0 && rows[index - 1].title == title)
                || rows.get(index + 1).is_some_and(|row| row.title == title);
            let row = &mut rows[index];
            if repeated {
                row.detail = [label(&row.bucket.id), label(&row.bucket.name)]
                    .into_iter()
                    .flatten()
                    .find(|detail| *detail != title);
                if let Some(detail) = row.detail {
                    row.width += detail.chars().count() + 3;
                }
            }
            label_width = label_width.max(row.width);
            if row.tenths >= 100 && row.tenths % 10 != 0 {
                percent_width = 4;
            }
        }

        for (index, row) in rows.iter().enumerate() {
            let branch = if index + 1 == rows.len() {
                '└'
            } else {
                '├'
            };
            write!(stdout, "{indent}{branch} {}", row.title)?;
            if let Some(detail) = row.detail {
                write!(stdout, " ({detail})")?;
            }
            let padding = label_width - row.width;
            write!(stdout, ": {0:padding$}", "")?;
            let whole = row.tenths / 10;
            let decimal = row.tenths % 10;
            if decimal == 0 {
                write!(stdout, "{whole:>percent_width$}% ")?;
            } else {
                let width = percent_width - 2;
                write!(stdout, "{whole:>width$}.{decimal}% ")?;
            }
            write_reset(&mut stdout, label(&row.bucket.reset_time), now, local_now)?;
        }
    }
    Ok(minimum)
}

fn write_reset(
    out: &mut impl Write,
    reset: Option<&str>,
    now: OffsetDateTime,
    local_now: Option<OffsetDateTime>,
) -> io::Result<()> {
    if let Some(reset) = reset.and_then(|reset| OffsetDateTime::parse(reset, &Rfc3339).ok())
        && reset > OffsetDateTime::UNIX_EPOCH
    {
        if let Some(local_now) = local_now
            && let Ok(offset) = UtcOffset::local_offset_at(reset)
            && let Some(local_reset) = reset.checked_to_offset(offset)
        {
            return write_reset_time(out, local_reset, local_now, false);
        }
        if let Some(utc_reset) = reset.checked_to_offset(UtcOffset::UTC) {
            return write_reset_time(out, utc_reset, now, true);
        }
    }
    writeln!(out, "reset time unavailable")
}

fn write_reset_time(
    out: &mut impl Write,
    reset: OffsetDateTime,
    now: OffsetDateTime,
    utc: bool,
) -> io::Result<()> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let future = reset > now;
    write!(out, "{} ", if future { "resets" } else { "reset" })?;
    if reset.date() != now.date() {
        let month = MONTHS[usize::from(u8::from(reset.month()) - 1)];
        write!(out, "{month} {} ", reset.day())?;
        if reset.year() != now.year() {
            write!(out, "{} ", reset.year())?;
        }
    }
    write!(out, "{:02}:{:02}", reset.hour(), reset.minute())?;
    if utc {
        write!(out, " UTC")?;
    }
    if future {
        let minutes = (reset - now).whole_minutes();
        let (amount, unit, extra, extra_unit) = match minutes {
            0 => return writeln!(out, " in <1m"),
            1..60 => (minutes, "m", 0, ""),
            60..1_440 => (minutes / 60, "h", minutes % 60, "m"),
            _ => (minutes / 1_440, "d", minutes / 60 % 24, "h"),
        };
        write!(out, " in {amount}{unit}")?;
        if extra > 0 {
            write!(out, " {extra}{extra_unit}")?;
        }
    }
    writeln!(out)
}

fn label(value: &Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|label| !label.is_empty())
}

enum ListProblem {
    SignIn,
    Busy,
    Timeout,
    Unmeasured,
    Changed,
    Unavailable,
}

fn list_usage(store: &Store, profile: &Profile) -> std::result::Result<Usage, ListProblem> {
    let output =
        native::usage_before(store, profile, Instant::now() + USAGE_TIMEOUT).map_err(|error| {
            match error.downcast_ref::<NativeFailure>() {
                Some(NativeFailure::SavedSignIn) => ListProblem::SignIn,
                Some(NativeFailure::Busy) => ListProblem::Busy,
                Some(NativeFailure::Timeout) => ListProblem::Timeout,
                None => ListProblem::Unavailable,
            }
        })?;
    if output.status.success()
        && let Ok(report) = parse_usage(&output.stdout)
    {
        return Ok(report);
    }
    if sign_in_required(&output.stderr) || sign_in_required(&output.stdout) {
        Err(ListProblem::SignIn)
    } else {
        Err(ListProblem::Unavailable)
    }
}

pub fn preflight(store: &Store, registry: Registry) -> Result<Registry> {
    let current = registry.resolve(None)?;
    if current.source == ProfileSource::Linked {
        return Ok(registry);
    }
    let deadline = Instant::now() + QUOTA_SCAN_BUDGET;
    match decide(store, &registry, current, deadline) {
        Ok(Decision::NoAlternate) => return Ok(registry),
        Ok(Decision::Healthy) => {}
        Ok(Decision::NoCandidate) => {
            eprintln!("agyswap: no comparable profile has quota remaining.");
        }
        Ok(Decision::Switch(target)) => {
            let mut switched = false;
            let result = store.try_update(|latest| {
                if !latest.launch_rotation_unchanged(&registry) {
                    return Ok(false);
                }
                switched = latest.rotate_if_selected(&registry, target)?;
                Ok(switched)
            });
            match result {
                Ok(Some(latest)) => {
                    if switched {
                        eprintln!(
                            "agyswap: switched from {:?} to {:?} before launch.",
                            current.name, target.name
                        );
                    }
                    return Ok(latest);
                }
                Ok(None) => {
                    eprintln!("agyswap: profile registry is busy, skipping automatic selection.");
                }
                Err(error) => eprintln!("agyswap: could not save automatic selection: {error:#}"),
            }
        }
        Err(error) => eprintln!("agyswap: {error:#}"),
    }
    // Even when no swap was possible, the selection may have changed during usage.
    store.read()
}

pub fn smart_switch(store: &Store) -> Result<()> {
    let registry = store.read()?;
    let current = registry.resolve(None)?;
    let deadline = Instant::now() + QUOTA_SCAN_BUDGET;
    let mut baseline = if current.source == ProfileSource::Linked {
        None
    } else {
        switch_quota(store, current, deadline)
    };
    let current_measured = baseline.is_some();
    let mut best: Option<(&Profile, f64)> = baseline
        .as_ref()
        .filter(|quota| current.rotation_eligible() && quota.usable > 0.0)
        .map(|quota| (current, quota.usable));

    for profile in registry
        .profiles()
        .iter()
        .filter(|profile| profile.rotation_eligible() && profile.name != current.name)
    {
        if Instant::now() >= deadline {
            eprintln!("agyswap: quota check budget expired before all profiles were checked.");
            break;
        }
        let Some(quota) = switch_quota(store, profile, deadline) else {
            continue;
        };
        if quota.usable == 0.0 {
            continue;
        }
        if let Some(base) = &baseline {
            let (Some(base_shared), Some(candidate_shared)) = (
                base.shared_effective_minimum(&quota),
                quota.shared_effective_minimum(base),
            ) else {
                ensure!(
                    current_measured,
                    "cannot compare quota because the selected profile could not report and the measured profiles have different quota bucket IDs"
                );
                eprintln!(
                    "agyswap: skipping {:?} because its quota bucket IDs differ from {:?}.",
                    profile.name, current.name
                );
                continue;
            };
            if candidate_shared == 0.0 {
                continue;
            }
            if current_measured && current.rotation_eligible() && candidate_shared <= base_shared {
                continue;
            }
            if best.is_none_or(|(best_profile, best_score)| {
                (current_measured && best_profile.name == current.name)
                    || candidate_shared > best_score
            }) {
                best = Some((profile, candidate_shared));
            }
        } else {
            let score = quota.usable;
            baseline = Some(quota);
            best = Some((profile, score));
        }
    }

    let (target, _) = best.context("no enabled profile has comparable quota remaining")?;
    let mut selection_applies = false;
    store.update(|latest| {
        selection_applies = latest.can_rotate_from(&registry, target);
        if selection_applies && latest.active() != Some(target.name.as_str()) {
            latest.select(&target.name)
        } else {
            Ok(false)
        }
    })?;
    if selection_applies {
        println!("Selected profile: {}", target.name);
    } else {
        eprintln!(
            "agyswap: skipped selection because the selected profile or target eligibility changed during the quota check."
        );
    }
    Ok(())
}

fn switch_quota(store: &Store, profile: &Profile, deadline: Instant) -> Option<Quota> {
    match query(store, profile, deadline) {
        Ok(quota) => Some(quota),
        Err(error) => {
            let reason = match error.downcast_ref::<NativeFailure>() {
                Some(NativeFailure::Busy) => "profile is busy",
                Some(NativeFailure::Timeout) => "agy usage timed out",
                Some(NativeFailure::SavedSignIn) => "re-login required",
                None => "quota unavailable",
            };
            eprintln!("agyswap: skipping profile {:?} ({reason}).", profile.name);
            None
        }
    }
}

enum Decision<'a> {
    NoAlternate,
    Healthy,
    NoCandidate,
    Switch(&'a Profile),
}

fn decide<'a>(
    store: &Store,
    registry: &'a Registry,
    current: &Profile,
    deadline: Instant,
) -> Result<Decision<'a>> {
    let mut candidates = registry.rotation_candidates(current)?.peekable();
    if candidates.peek().is_none() {
        return Ok(Decision::NoAlternate);
    }

    let active = query(store, current, deadline)?;
    if active.minimum > 0.0 {
        return Ok(Decision::Healthy);
    }

    let mut failed = false;
    for profile in candidates {
        let candidate = match query(store, profile, deadline) {
            Ok(quota) => quota,
            Err(error) => {
                failed = true;
                eprintln!("agyswap: {error:#}");
                if Instant::now() >= deadline {
                    break;
                }
                continue;
            }
        };
        let (Some(active_shared), Some(candidate_shared)) = (
            active.shared_effective_minimum(&candidate),
            candidate.shared_effective_minimum(&active),
        ) else {
            eprintln!(
                "agyswap: skipping {:?} because its quota bucket IDs differ from {:?}",
                profile.name, current.name
            );
            continue;
        };
        if active_shared == 0.0 && candidate_shared > 0.0 {
            return Ok(Decision::Switch(profile));
        }
    }

    ensure!(
        !failed,
        "quota checks failed and found no comparable profile with quota remaining"
    );
    Ok(Decision::NoCandidate)
}

fn query(store: &Store, profile: &Profile, deadline: Instant) -> Result<Quota> {
    fetch(store, profile, deadline)
        .with_context(|| format!("checking quota for profile {:?}", profile.name))
}

fn fetch(store: &Store, profile: &Profile, deadline: Instant) -> Result<Quota> {
    let output = native::usage_before(store, profile, deadline)?;
    if !output.status.success() {
        let detail = if output.stderr.is_empty() {
            &output.stdout
        } else {
            &output.stderr
        };
        bail!(
            "agy usage failed ({}): {}",
            output.status,
            String::from_utf8_lossy(detail).trim()
        );
    }
    parse_quota(&output.stdout)
}

#[derive(Clone)]
struct Quota {
    // Maps each enabled bucket ID to the minimum remaining fraction across
    // all enabled buckets in its containing model group.
    group_effective: HashMap<String, f64>,
    minimum: f64,
    usable: f64,
}

impl Quota {
    fn shared_effective_minimum(&self, other: &Self) -> Option<f64> {
        let mut minimum: Option<f64> = None;
        for (id, &effective) in &self.group_effective {
            if other.group_effective.contains_key(id) {
                minimum = Some(minimum.map_or(effective, |current| current.min(effective)));
            }
        }
        minimum
    }
}

#[derive(Deserialize)]
struct Envelope {
    status: String,
    command: Report,
}

#[derive(Deserialize)]
struct Report {
    name: String,
    data: Usage,
}

#[derive(Deserialize)]
struct Usage {
    groups: Vec<Group>,
}

#[derive(Deserialize)]
struct Group {
    #[serde(default)]
    name: Value,
    buckets: Vec<Bucket>,
}

#[derive(Deserialize)]
struct Bucket {
    #[serde(default)]
    disabled: bool,
    #[serde(default)]
    id: Value,
    #[serde(default)]
    name: Value,
    #[serde(default)]
    window: Value,
    #[serde(default)]
    reset_time: Value,
    #[serde(default)]
    remaining_fraction: Value,
}

impl Bucket {
    fn remaining(&self) -> Option<f64> {
        self.remaining_fraction
            .as_f64()
            .filter(|fraction| (0.0..=1.0).contains(fraction))
    }
}

fn parse_usage(bytes: &[u8]) -> Result<Usage> {
    let response: Envelope =
        serde_json::from_slice(bytes).context("reading native agy usage JSON")?;
    ensure!(
        response.status == "SUCCESS" && response.command.name == "usage",
        "agy usage did not return a successful usage report"
    );
    Ok(response.command.data)
}

fn parse_quota(bytes: &[u8]) -> Result<Quota> {
    let mut group_effective = HashMap::new();
    let mut minimum = 1.0_f64;
    let mut usable = 0.0_f64;
    for group in parse_usage(bytes)?.groups {
        let mut group_ids = Vec::new();
        let mut group_min: Option<f64> = None;
        for bucket in group.buckets {
            if bucket.disabled {
                continue;
            }
            let remaining = bucket.remaining();
            let id = match bucket.id {
                Value::String(id) if !id.is_empty() => id,
                _ => bail!("agy usage returned a bucket with no ID"),
            };
            let remaining = remaining.with_context(|| {
                format!("agy usage bucket {id:?} has no valid remaining fraction")
            })?;
            minimum = minimum.min(remaining);
            group_min = Some(group_min.map_or(remaining, |current| current.min(remaining)));
            group_ids.push(id);
        }
        if let Some(group_min) = group_min {
            usable = usable.max(group_min);
            for id in group_ids {
                ensure!(
                    group_effective.insert(id, group_min).is_none(),
                    "agy usage returned duplicate bucket IDs"
                );
            }
        }
    }
    ensure!(
        !group_effective.is_empty(),
        "agy usage returned no measured quota buckets"
    );
    Ok(Quota {
        group_effective,
        minimum,
        usable,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_time_uses_local_day_and_counts_down_to_the_instant() {
        let now = OffsetDateTime::parse("2026-12-02T17:24:00-05:00", &Rfc3339).unwrap();
        for (reset, expected) in [
            ("2026-12-02T19:10:00-05:00", "resets 19:10 in 1h 46m\n"),
            (
                "2026-12-03T12:00:00-05:00",
                "resets Dec 3 12:00 in 18h 36m\n",
            ),
            ("2026-12-04T20:00:00-05:00", "resets Dec 4 20:00 in 2d 2h\n"),
            ("2026-12-02T17:24:01-05:00", "resets 17:24 in <1m\n"),
            ("2026-12-02T17:23:00-05:00", "reset 17:23\n"),
        ] {
            let mut output = Vec::new();
            let reset = OffsetDateTime::parse(reset, &Rfc3339).unwrap();
            write_reset_time(&mut output, reset, now, false).unwrap();
            assert_eq!(output, expected.as_bytes());
        }
    }

    #[test]
    fn reset_time_labels_utc_fallback_and_unknown_values() {
        let now = OffsetDateTime::parse("2026-12-31T23:55:00Z", &Rfc3339).unwrap();
        for (reset, expected) in [
            (
                Some("2026-12-31T19:10:00-05:00"),
                "resets Jan 1 2027 00:10 UTC in 15m\n",
            ),
            (Some("2000-12-07T19:00:00Z"), "reset Dec 7 2000 19:00 UTC\n"),
            (Some("1970-01-01T00:00:00Z"), "reset time unavailable\n"),
            (
                Some("1970-01-01T07:00:00+07:00"),
                "reset time unavailable\n",
            ),
            (Some("1969-12-31T23:59:59Z"), "reset time unavailable\n"),
            (Some("unavailable"), "reset time unavailable\n"),
            (None, "reset time unavailable\n"),
        ] {
            let mut output = Vec::new();
            write_reset(&mut output, reset, now, None).unwrap();
            assert_eq!(output, expected.as_bytes());
        }
    }
}
