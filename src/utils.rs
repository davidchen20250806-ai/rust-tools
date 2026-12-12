use crate::models::*;
use base64::{engine::general_purpose, Engine as _};
use chrono::{DateTime, TimeZone, Utc};
use cron::Schedule;
use ipnetwork::IpNetwork;
use qrcode::render::svg;
use qrcode::QrCode;
use rand::Rng;
use serde_json::Value;
use similar::{ChangeTag, TextDiff};
use std::collections::BTreeSet;
use std::str::FromStr;

pub fn format_sql(sql: &str) -> String {
    let options = sqlformat::FormatOptions {
        indent: sqlformat::Indent::Spaces(2),
        uppercase: true,
        lines_between_queries: 1,
    };
    sqlformat::format(sql, &sqlformat::QueryParams::None, options)
}

pub fn compute_diff(old: &str, new: &str) -> DiffResponse {
    let diff = TextDiff::from_lines(old, new);
    let mut chunks = Vec::new();

    for change in diff.iter_all_changes() {
        let tag = match change.tag() {
            ChangeTag::Delete => "delete",
            ChangeTag::Insert => "insert",
            ChangeTag::Equal => "equal",
        };
        chunks.push(DiffChunk {
            tag: tag.to_string(),
            text: change.to_string(),
        });
    }
    DiffResponse { chunks }
}

const DOW_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// 标准 crontab 的星期取值：0/7=周日，1=周一 … 6=周六。
/// `cron` crate 内部是 1=周日 … 7=周六，必须先转成名字再交给它。
fn dow_to_num(s: &str) -> Result<u32, String> {
    match s.to_ascii_lowercase().as_str() {
        "sun" | "sunday" => Ok(0),
        "mon" | "monday" => Ok(1),
        "tue" | "tues" | "tuesday" => Ok(2),
        "wed" | "wednesday" => Ok(3),
        "thu" | "thurs" | "thursday" => Ok(4),
        "fri" | "friday" => Ok(5),
        "sat" | "saturday" => Ok(6),
        _ => match s.parse::<u32>() {
            Ok(n) if n <= 7 => Ok(n % 7),
            Ok(n) => Err(format!("星期取值 {} 超出 0-7", n)),
            Err(_) => Err(format!("无法识别的星期 '{}'（可用 0-7 或 Sun-Sat）", s)),
        },
    }
}

fn split_step<'a>(tok: &'a str, label: &str) -> Result<(&'a str, usize), String> {
    match tok.split_once('/') {
        Some((base, step)) => {
            let n: usize = step
                .parse()
                .map_err(|_| format!("{}步长 '{}' 不是数字", label, step))?;
            if n == 0 {
                return Err(format!("{}步长必须大于 0", label));
            }
            Ok((base, n))
        }
        None => Ok((tok, 1)),
    }
}

/// 把星期字段展开成标准周的集合，再输出 crate 能识别的名字列表。
fn normalize_dow(field: &str) -> Result<String, String> {
    let mut set = BTreeSet::new();
    for tok in field.split(',') {
        let tok = tok.trim();
        if tok.is_empty() {
            return Err("星期字段中存在空值".to_string());
        }
        let (base, step) = split_step(tok, "星期字段")?;
        let values: Vec<u32> = if base == "*" {
            (0..=6).collect()
        } else if let Some((a, b)) = base.split_once('-') {
            let lo = dow_to_num(a)?;
            let hi = dow_to_num(b)?;
            if lo > hi {
                return Err(format!("星期区间 {}-{} 起始值大于结束值", a, b));
            }
            (lo..=hi).collect()
        } else {
            vec![dow_to_num(base)?]
        };
        for v in values.into_iter().step_by(step) {
            set.insert(v % 7);
        }
    }
    if set.len() == 7 {
        return Ok("*".to_string());
    }
    Ok(set
        .iter()
        .map(|n| DOW_NAMES[*n as usize])
        .collect::<Vec<_>>()
        .join(","))
}

fn check_number(value: &str, min: u32, max: u32, label: &str) -> Result<u32, String> {
    match value.parse::<u32>() {
        Ok(n) if n >= min && n <= max => Ok(n),
        Ok(n) => Err(format!("{}取值 {} 超出 {}-{}", label, n, min, max)),
        Err(_) => Err(format!("{}包含无法识别的值 '{}'", label, value)),
    }
}

/// 逐字段校验，给出能定位到具体字段的错误提示，而不是笼统的 "Invalid cron expression"。
fn validate_field(field: &str, idx: usize) -> Result<(), String> {
    let (min, max, label, names_ok) = match idx {
        0 => (0, 59, "秒字段", false),
        1 => (0, 59, "分钟字段", false),
        2 => (0, 23, "小时字段", false),
        3 => (1, 31, "「日」字段", false),
        4 => (1, 12, "「月」字段", true),
        5 => (0, 7, "星期字段", true),
        _ => (1970, 2199, "「年」字段", false),
    };
    for tok in field.split(',') {
        let tok = tok.trim();
        if tok.is_empty() {
            return Err(format!("{}中存在空值", label));
        }
        let (base, _) = split_step(tok, label)?;
        if base == "*" {
            continue;
        }
        if let Some((a, b)) = base.split_once('-') {
            if a.bytes().all(|c| c.is_ascii_alphabetic())
                || b.bytes().all(|c| c.is_ascii_alphabetic())
            {
                if !names_ok {
                    return Err(format!("{}不支持名称 '{}-{}'", label, a, b));
                }
                continue;
            }
            let lo = check_number(a, min, max, label)?;
            let hi = check_number(b, min, max, label)?;
            if lo > hi {
                return Err(format!("{}区间 {}-{} 起始值大于结束值", label, lo, hi));
            }
        } else if base.bytes().all(|c| c.is_ascii_alphabetic()) {
            if !names_ok {
                return Err(format!("{}不支持名称 '{}'", label, base));
            }
        } else {
            check_number(base, min, max, label)?;
        }
    }
    Ok(())
}

fn fail(message: String) -> CronResponse {
    CronResponse {
        valid: false,
        next_runs: vec![],
        error: message,
        hint: String::new(),
        normalized: String::new(),
    }
}

/// 采样预览：首日最多取 3 次，之后每天只取首次，避免「每分钟」类表达式
/// 把 5 条预览全挤在同一段 5 分钟里，让人误以为调度只跑几次。
fn day_end(day: chrono::NaiveDate) -> DateTime<Utc> {
    let next = day.succ_opt().unwrap_or(day);
    let midnight = next.and_hms_opt(0, 0, 0).unwrap();
    Utc.from_utc_datetime(&midnight) - chrono::Duration::seconds(1)
}

/// 采样预览：首日最多取 3 次，之后每天只取首次。
///
/// 这里不用「逐条遍历再丢弃」的写法：像 `* * 4 1 *` 这种每天触发 1440 次的表达式，
/// 逐条扫描会吃掉几万次迭代。改成每天取完就把游标直接推到当天末尾，
/// 由 `Schedule::after` 直接算出下一天的首次触发。
fn sample_runs(schedule: &Schedule, limit: usize) -> (Vec<DateTime<Utc>>, bool) {
    let mut runs: Vec<DateTime<Utc>> = Vec::new();
    let mut cursor = Utc::now();
    let mut first_day: Option<chrono::NaiveDate> = None;
    let mut first_day_taken = 0usize;

    while runs.len() < limit {
        let Some(dt) = schedule.after(&cursor).next() else {
            break;
        };
        let day = dt.naive_utc().date();
        let on_first_day = match first_day {
            None => {
                first_day = Some(day);
                true
            }
            Some(fd) => fd == day,
        };
        runs.push(dt);
        if on_first_day && first_day_taken < 2 {
            // 首日继续取后续几次（同一秒不会重复触发，直接以本次时间为游标）
            first_day_taken += 1;
            cursor = dt;
        } else {
            // 该日采样结束，推到次日 00:00 之前
            cursor = day_end(day);
        }
    }

    let more = runs
        .last()
        .map(|last| schedule.after(last).next().is_some())
        .unwrap_or(false);
    (runs, more)
}

pub fn check_cron(cron: &str) -> CronResponse {
    let raw = cron.trim();
    if raw.is_empty() {
        return fail("表达式为空".to_string());
    }
    let mut fields: Vec<String> = raw.split_whitespace().map(str::to_string).collect();
    let segments = fields.len();
    if segments == 5 {
        // 标准 5 段（分 时 日 月 周），crate 需要秒字段，补 0。
        fields.insert(0, "0".to_string());
    } else if segments != 6 && segments != 7 {
        return fail(format!(
            "需要 5 段（分 时 日 月 周），或 6/7 段（秒 分 时 日 月 周 [年]），当前 {} 段",
            segments
        ));
    }

    // 第 5 段固定是星期（6 段和 7 段格式里位置相同）。
    match normalize_dow(&fields[5]) {
        Ok(v) => fields[5] = v,
        Err(e) => return fail(e),
    }
    for (idx, field) in fields.iter().enumerate() {
        if let Err(e) = validate_field(field, idx) {
            return fail(e);
        }
    }

    let normalized = fields.join(" ");
    let schedule = match Schedule::from_str(&normalized) {
        Ok(s) => s,
        Err(_) => {
            return fail(format!(
                "无法解析该表达式：{}（示例：0 9 * * Mon-Fri）",
                normalized
            ))
        }
    };

    let (runs, more) = sample_runs(&schedule, 8);
    if runs.is_empty() {
        return CronResponse {
            valid: true,
            next_runs: vec![],
            error: String::new(),
            hint: "该表达式永远不会触发（例如 2 月 31 日），请检查日期与月份的组合".to_string(),
            normalized,
        };
    }

    let hint = if more {
        format!("仅展示前 {} 次，实际还会继续触发（预览按天抽样）", runs.len())
    } else {
        String::new()
    };
    CronResponse {
        valid: true,
        next_runs: runs
            .iter()
            .map(|dt| dt.format("%Y-%m-%d %H:%M:%S UTC").to_string())
            .collect(),
        error: String::new(),
        hint,
        normalized,
    }
}

pub fn calculate_subnet(ip: &str, cidr: u8) -> SubnetResponse {
    let net_str = format!("{}/{}", ip, cidr);
    if let Ok(net) = net_str.parse::<IpNetwork>() {
        let mask = net.mask();
        let network = net.network();

        let (broadcast, first_ip, last_ip, wildcard, binary_ip, binary_mask, ip_class, ip_type) =
            match net {
                IpNetwork::V4(v4_net) => {
                    let broadcast = v4_net.broadcast();
                    let mask_u32 = u32::from(v4_net.mask());
                    let wildcard_u32 = !mask_u32;
                    let wildcard = std::net::Ipv4Addr::from(wildcard_u32).to_string();

                    let first = if v4_net.prefix() >= 31 {
                        v4_net.network()
                    } else {
                        std::net::Ipv4Addr::from(u32::from(v4_net.network()) + 1)
                    };
                    let last = if v4_net.prefix() >= 31 {
                        v4_net.broadcast()
                    } else {
                        std::net::Ipv4Addr::from(u32::from(v4_net.broadcast()) - 1)
                    };

                    let ip_u32 = u32::from(v4_net.ip());
                    let bin_ip = format!(
                        "{:08b}.{:08b}.{:08b}.{:08b}",
                        ip_u32 >> 24,
                        (ip_u32 >> 16) & 0xFF,
                        (ip_u32 >> 8) & 0xFF,
                        ip_u32 & 0xFF
                    );
                    let bin_mask = format!(
                        "{:08b}.{:08b}.{:08b}.{:08b}",
                        mask_u32 >> 24,
                        (mask_u32 >> 16) & 0xFF,
                        (mask_u32 >> 8) & 0xFF,
                        mask_u32 & 0xFF
                    );

                    let first_octet = (ip_u32 >> 24) as u8;
                    let class = if first_octet < 128 {
                        "A"
                    } else if first_octet < 192 {
                        "B"
                    } else if first_octet < 224 {
                        "C"
                    } else if first_octet < 240 {
                        "D (Multicast)"
                    } else {
                        "E (Reserved)"
                    };

                    let type_ = if v4_net.ip().is_private() {
                        "Private"
                    } else {
                        "Public"
                    };

                    (
                        broadcast.to_string(),
                        first.to_string(),
                        last.to_string(),
                        wildcard,
                        bin_ip,
                        bin_mask,
                        class.to_string(),
                        type_.to_string(),
                    )
                }
                IpNetwork::V6(v6_net) => (
                    "".to_string(),
                    v6_net.network().to_string(),
                    "".to_string(),
                    "".to_string(),
                    "".to_string(),
                    "".to_string(),
                    "IPv6".to_string(),
                    "Public".to_string(),
                ),
            };

        let total_hosts = if net.prefix() == 32 {
            1
        } else {
            2u64.pow(32 - net.prefix() as u32)
        };
        let usable_hosts = total_hosts.saturating_sub(2);

        SubnetResponse {
            valid: true,
            ip: ip.to_string(),
            cidr: cidr.to_string(),
            mask: mask.to_string(),
            wildcard,
            network: network.to_string(),
            broadcast,
            first_ip,
            last_ip,
            total_hosts,
            usable_hosts,
            ip_class,
            ip_type,
            binary_ip,
            binary_mask,
        }
    } else {
        SubnetResponse {
            valid: false,
            ip: ip.to_string(),
            cidr: cidr.to_string(),
            mask: "".into(),
            wildcard: "".into(),
            network: "".into(),
            broadcast: "".into(),
            first_ip: "".into(),
            last_ip: "".into(),
            total_hosts: 0,
            usable_hosts: 0,
            ip_class: "".into(),
            ip_type: "".into(),
            binary_ip: "".into(),
            binary_mask: "".into(),
        }
    }
}

pub fn calculate_md5(text: &str) -> Md5Response {
    let digest = md5::compute(text);
    let hash = format!("{:x}", digest);
    Md5Response {
        md5_32_lower: hash.clone(),
        md5_32_upper: hash.to_uppercase(),
        md5_16_lower: hash[8..24].to_string(),
        md5_16_upper: hash[8..24].to_uppercase(),
    }
}

pub fn generate_token(
    length: usize,
    uppercase: bool,
    lowercase: bool,
    numbers: bool,
    symbols: bool,
) -> String {
    let mut charset = String::new();
    if uppercase {
        charset.push_str("ABCDEFGHIJKLMNOPQRSTUVWXYZ");
    }
    if lowercase {
        charset.push_str("abcdefghijklmnopqrstuvwxyz");
    }
    if numbers {
        charset.push_str("0123456789");
    }
    if symbols {
        charset.push_str("!@#$%^&*()_+-=[]{}|;:,.<>?");
    }

    if charset.is_empty() {
        return String::new();
    }

    let mut rng = rand::thread_rng();
    (0..length)
        .map(|_| {
            let idx = rng.gen_range(0..charset.len());
            charset.chars().nth(idx).unwrap()
        })
        .collect()
}

pub fn generate_uuids(config: UuidConfig) -> Vec<String> {
    let mut res = Vec::new();
    for _ in 0..config.count {
        let uuid = uuid::Uuid::new_v4();
        let mut s = if config.hyphens {
            uuid.to_string()
        } else {
            uuid.simple().to_string()
        };
        if config.uppercase {
            s = s.to_uppercase();
        }
        res.push(s);
    }
    res
}

pub fn parse_date(input: &str) -> DateResponse {
    let get_dt = || -> Option<chrono::DateTime<Utc>> {
        let trimmed_input = input.trim();
        if let Ok(ts) = trimmed_input.parse::<i64>() {
            return if ts > 100_000_000_000 {
                // Heuristic for milliseconds
                Utc.timestamp_millis_opt(ts).single()
            } else {
                Utc.timestamp_opt(ts, 0).single()
            };
        }

        if let Ok(d) = chrono::DateTime::parse_from_rfc3339(trimmed_input) {
            return Some(d.with_timezone(&Utc));
        }

        let formats = [
            "%Y-%m-%dT%H:%M:%S",
            "%Y-%m-%dT%H:%M",
            "%Y-%m-%d %H:%M:%S",
            "%Y-%m-%d %H:%M",
            "%Y-%m-%d",
            "%Y/%m/%d %H:%M:%S",
            "%Y/%m/%d",
        ];

        for fmt in formats {
            if let Ok(ndt) = chrono::NaiveDateTime::parse_from_str(trimmed_input, fmt) {
                return Some(Utc.from_utc_datetime(&ndt));
            }
            if let Ok(nd) = chrono::NaiveDate::parse_from_str(trimmed_input, fmt) {
                if let Some(ndt) = nd.and_hms_opt(0, 0, 0) {
                    return Some(Utc.from_utc_datetime(&ndt));
                }
            }
        }

        None
    };

    if let Some(dt) = get_dt() {
        DateResponse {
            valid: true,
            unix_sec: dt.timestamp(),
            unix_milli: dt.timestamp_millis(),
            iso_8601: dt.to_rfc3339(),
            human_utc: dt.format("%Y-%m-%d %H:%M:%S UTC").to_string(),
            error: None,
        }
    } else {
        DateResponse {
            valid: false,
            unix_sec: 0,
            unix_milli: 0,
            iso_8601: "".to_string(),
            human_utc: "".to_string(),
            error: Some("无效的日期格式或不存在的日期 (Invalid or non-existent date)".to_string()),
        }
    }
}

pub fn convert_color(input: &str) -> ColorResponse {
    match csscolorparser::parse(input) {
        Ok(c) => {
            let [r, g, b, _a] = c.to_rgba8();
            let hex = c.to_hex_string();
            let rgb = c.to_rgb_string();
            let (h, s, l, _a) = c.to_hsla();
            let hsl = format!("hsl({:.0}, {:.0}%, {:.0}%)", h, s * 100.0, l * 100.0);

            let r_f = r as f64 / 255.0;
            let g_f = g as f64 / 255.0;
            let b_f = b as f64 / 255.0;
            let k = 1.0 - r_f.max(g_f).max(b_f);
            let cmyk = if k == 1.0 {
                "cmyk(0%, 0%, 0%, 100%)".to_string()
            } else {
                let c_v = (1.0 - r_f - k) / (1.0 - k);
                let m_v = (1.0 - g_f - k) / (1.0 - k);
                let y_v = (1.0 - b_f - k) / (1.0 - k);
                format!(
                    "cmyk({:.0}%, {:.0}%, {:.0}%, {:.0}%)",
                    c_v * 100.0,
                    m_v * 100.0,
                    y_v * 100.0,
                    k * 100.0
                )
            };

            ColorResponse {
                valid: true,
                hex,
                rgb,
                hsl,
                cmyk,
            }
        }
        Err(_) => ColorResponse {
            valid: false,
            hex: "".into(),
            rgb: "".into(),
            hsl: "".to_string(),
            cmyk: "".into(),
        },
    }
}

pub fn process_base64(text: &str, action: &str) -> String {
    if action == "encode" {
        general_purpose::STANDARD.encode(text)
    } else {
        String::from_utf8(general_purpose::STANDARD.decode(text).unwrap_or_default())
            .unwrap_or_default()
    }
}

pub fn process_json(input: &str) -> (String, String, Option<String>) {
    match serde_json::from_str::<Value>(input) {
        Ok(v) => (
            serde_json::to_string_pretty(&v).unwrap_or_default(),
            serde_json::to_string(&v).unwrap_or_default(),
            None,
        ),
        Err(e) => (String::new(), String::new(), Some(e.to_string())),
    }
}

pub fn process_url(
    input: &str,
) -> (
    String,
    String,
    String,
    String,
    String,
    Vec<(String, String)>,
) {
    let encoded = ::urlencoding::encode(input).to_string();
    let decoded = urlencoding::decode(input).unwrap_or_default().to_string();

    let mut protocol = String::new();
    let mut host = String::new();
    let mut path = String::new();
    let mut params = Vec::new();

    if let Ok(u) = url::Url::parse(input) {
        protocol = u.scheme().to_string();
        host = u.host_str().unwrap_or("").to_string();
        path = u.path().to_string();
        for (k, v) in u.query_pairs() {
            params.push((k.to_string(), v.to_string()));
        }
    }

    (encoded, decoded, protocol, host, path, params)
}

pub fn generate_password_strong(
    length: usize,
    uppercase: bool,
    lowercase: bool,
    numbers: bool,
    symbols: bool,
) -> String {
    generate_token(length, uppercase, lowercase, numbers, symbols)
}

pub fn generate_qr(text: &str) -> Result<String, String> {
    let code = QrCode::new(text).map_err(|e| e.to_string())?;
    let svg = code.render::<svg::Color>().build();
    Ok(svg)
}

pub fn yaml_to_toml(yaml: &str) -> (String, String) {
    match serde_yaml::from_str::<Value>(yaml) {
        Ok(v) => match toml::to_string(&v) {
            Ok(t) => (t, String::new()),
            Err(e) => (String::new(), e.to_string()),
        },
        Err(e) => (String::new(), e.to_string()),
    }
}

pub fn toml_to_yaml(toml: &str) -> (String, String) {
    match toml::from_str::<Value>(toml) {
        Ok(v) => match serde_yaml::to_string(&v) {
            Ok(s) => (s, String::new()),
            Err(e) => (String::new(), e.to_string()),
        },
        Err(e) => (String::new(), e.to_string()),
    }
}

pub fn parse_jwt(token: &str) -> JwtResponse {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return JwtResponse {
            error: Some("Invalid JWT format".into()),
            header: "".into(),
            payload: "".into(),
        };
    }
    let decode = |s: &str| -> String {
        let s = s.replace('-', "+").replace('_', "/");
        let padded = match s.len() % 4 {
            2 => format!("{}==", s),
            3 => format!("{}=", s),
            _ => s,
        };
        String::from_utf8(general_purpose::STANDARD.decode(padded).unwrap_or_default())
            .unwrap_or_default()
    };

    JwtResponse {
        error: None,
        header: decode(parts[0]),
        payload: decode(parts[1]),
    }
}

pub fn test_regex(pattern: &str, text: &str) -> RegexResponse {
    match ::regex::RegexBuilder::new(pattern).multi_line(true).build() {
        Ok(re) => {
            let matches: Vec<String> = re.find_iter(text).map(|m| m.as_str().to_string()).collect();
            RegexResponse {
                count: matches.len(),
                matches,
                error: None,
            }
        }
        Err(e) => RegexResponse {
            matches: vec![],
            count: 0,
            error: Some(e.to_string()),
        },
    }
}

pub fn get_common_regex(key: &str) -> &str {
    match key {
        "email" => r"^[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+\.[a-zA-Z]{2,}$",
        "phone_cn" => r"^1[3-9]\d{9}$",
        "ipv4" => r"^((25[0-5]|2[0-4]\d|[01]?\d\d?)\.){3}(25[0-5]|2[0-4]\d|[01]?\d\d?)$",
        "url" => r"^https?://([\w-]+\.)+[\w-]+(/[\w-./?%&=]*)?$",
        _ => "",
    }
}

pub fn process_escape(text: &str, mode: &str) -> String {
    match mode {
        "html_enc" => html_escape::encode_text(text).to_string(),
        "html_dec" => html_escape::decode_html_entities(text).to_string(),
        "json_enc" => text
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
            .replace('\t', "\\t"),
        "json_dec" => text
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
            .replace("\\n", "\n")
            .replace("\\r", "\r")
            .replace("\\t", "\t"),
        _ => text.to_string(),
    }
}

pub fn generate_nginx_config(req: &crate::models::system::NginxRequest) -> String {
    let domain = &req.domain;
    let port = req.port;
    let root = &req.root;
    let locations = &req.locations;
    let upstream = &req.upstream;
    let https = req.https;
    let force_https = req.force_https;
    let ssl_cert = &req.ssl_cert;
    let ssl_key = &req.ssl_key;
    let gzip = req.gzip;
    let client_max_body_size = &req.client_max_body_size;
    let keepalive_timeout = &req.keepalive_timeout;
    let proxy_connect_timeout = &req.proxy_connect_timeout;
    let proxy_read_timeout = &req.proxy_read_timeout;
    let proxy_send_timeout = &req.proxy_send_timeout;
    let mut conf = String::new();

    if !upstream.trim().is_empty() {
        conf.push_str("upstream backend {\n");
        for line in upstream.lines() {
            if !line.trim().is_empty() {
                conf.push_str(&format!("    server {};\n", line.trim()));
            }
        }
        conf.push_str("}\n\n");
    }

    conf.push_str("server {\n");
    conf.push_str(&format!("    listen {};\n", port));
    if https {
        conf.push_str("    listen 443 ssl;\n");
    }
    conf.push_str(&format!(
        "    server_name {};\n",
        if domain.is_empty() {
            "localhost"
        } else {
            domain
        }
    ));

    if https {
        conf.push_str(&format!(
            "    ssl_certificate {};\n",
            if ssl_cert.is_empty() {
                "/etc/nginx/ssl/cert.pem"
            } else {
                ssl_cert
            }
        ));
        conf.push_str(&format!(
            "    ssl_certificate_key {};\n",
            if ssl_key.is_empty() {
                "/etc/nginx/ssl/key.pem"
            } else {
                ssl_key
            }
        ));
    }

    if force_https && port != 443 {
        conf.push_str("    if ($scheme != \"https\") {\n");
        conf.push_str("        return 301 https://$host$request_uri;\n");
        conf.push_str("    }\n");
    }

    if !root.is_empty() {
        conf.push_str(&format!("    root {};\n", root));
    }
    conf.push_str("    index index.html index.htm;\n");

    if gzip {
        conf.push_str("    gzip on;\n");
        conf.push_str("    gzip_types text/plain text/css application/json application/javascript text/xml application/xml application/xml+rss text/javascript;\n");
    }

    if !client_max_body_size.is_empty() {
        conf.push_str(&format!(
            "    client_max_body_size {};\n",
            client_max_body_size
        ));
    }
    if !keepalive_timeout.is_empty() {
        conf.push_str(&format!("    keepalive_timeout {};\n", keepalive_timeout));
    }

    for loc in locations {
        conf.push_str(&format!("\n    location {} {{\n", loc.path));
        if !loc.root.is_empty() {
            conf.push_str(&format!("        root {};\n", loc.root));
        }
        if !loc.proxy.is_empty() {
            conf.push_str(&format!("        proxy_pass {};\n", loc.proxy));
            conf.push_str("        proxy_set_header Host $host;\n");
            conf.push_str("        proxy_set_header X-Real-IP $remote_addr;\n");
            if !proxy_connect_timeout.is_empty() {
                conf.push_str(&format!(
                    "        proxy_connect_timeout {};\n",
                    proxy_connect_timeout
                ));
            }
            if !proxy_read_timeout.is_empty() {
                conf.push_str(&format!(
                    "        proxy_read_timeout {};\n",
                    proxy_read_timeout
                ));
            }
            if !proxy_send_timeout.is_empty() {
                conf.push_str(&format!(
                    "        proxy_send_timeout {};\n",
                    proxy_send_timeout
                ));
            }
        } else if loc.spa {
            conf.push_str("        try_files $uri $uri/ /index.html;\n");
        }
        conf.push_str("    }\n");
    }

    conf.push_str("}\n");
    conf
}

#[cfg(test)]
mod cron_tests {
    use super::*;
    use chrono::Datelike;

    fn first_weekday(expr: &str) -> chrono::Weekday {
        let res = check_cron(expr);
        assert!(res.valid, "{} 应合法，实际错误: {}", expr, res.error);
        assert!(!res.next_runs.is_empty(), "{} 不应为空", expr);
        let dt = DateTime::parse_from_str(
            &format!("{} +0000", res.next_runs[0].trim_end_matches(" UTC")),
            "%Y-%m-%d %H:%M:%S %z",
        )
        .expect("解析时间失败");
        dt.weekday()
    }

    #[test]
    fn five_fields_are_prefixed_with_seconds() {
        let res = check_cron("* * 4 * *");
        assert!(res.valid, "{}", res.error);
        assert_eq!(res.normalized, "0 * * 4 * *");
    }

    #[test]
    fn preview_spans_multiple_days() {
        let res = check_cron("* * 4 * *");
        assert!(res.valid);
        assert!(!res.next_runs.is_empty(), "预览不应为空");
        let days: BTreeSet<&str> = res
            .next_runs
            .iter()
            .map(|s| &s[..10])
            .collect();
        assert!(
            days.len() >= 3,
            "每分钟表达式应跨多天采样，实际: {:?}",
            res.next_runs
        );
        assert!(res.next_runs.len() <= 8);
        assert!(res.hint.contains("仅展示"), "hint={}", res.hint);
    }

    #[test]
    fn day_of_week_matches_standard_crontab() {
        // 标准 crontab：1=周一，0/7=周日
        assert_eq!(first_weekday("0 0 * * 1"), chrono::Weekday::Mon);
        assert_eq!(first_weekday("0 0 * * 0"), chrono::Weekday::Sun);
        assert_eq!(first_weekday("0 0 * * 7"), chrono::Weekday::Sun);
        assert_eq!(first_weekday("0 9 * * MON-FRI"), chrono::Weekday::Mon);
        assert_eq!(check_cron("0 0 * * 0").next_runs, check_cron("0 0 * * 7").next_runs);
    }

    #[test]
    fn day_of_week_ranges_and_steps() {
        let res = check_cron("0 0 * * 1-5");
        assert!(res.valid, "{}", res.error);
        assert_eq!(res.normalized, "0 0 0 * * Mon,Tue,Wed,Thu,Fri");
        let res = check_cron("0 0 * * */2");
        assert!(res.valid, "{}", res.error);
        assert_eq!(res.normalized, "0 0 0 * * Sun,Tue,Thu,Sat");
    }

    #[test]
    fn invalid_field_values_are_reported_precisely() {
        let res = check_cron("0 0 * * 8");
        assert!(!res.valid);
        assert!(res.error.contains("星期"), "error={}", res.error);
        assert!(res.error.contains("0-7"), "error={}", res.error);

        let res = check_cron("61 0 * * *");
        assert!(!res.valid);
        assert!(res.error.contains("分钟"), "error={}", res.error);
    }

    #[test]
    fn wrong_field_count_is_explained() {
        let res = check_cron("* * 4 **");
        assert!(!res.valid);
        assert!(res.error.contains("段"), "error={}", res.error);
    }

    #[test]
    fn yearly_schedule_is_not_truncated() {
        // 每天 1440 次的表达式，采样不能因为扫描上限被截断
        let res = check_cron("* * 4 1 *");
        assert!(res.valid, "{}", res.error);
        assert_eq!(res.next_runs.len(), 8, "年度表达式应取满 8 条: {:?}", res.next_runs);
        for r in &res.next_runs {
            assert_eq!(&r[5..10], "01-04", "触发月份/日期不对: {}", r);
        }
        let years: Vec<i32> = res.next_runs.iter().map(|r| r[..4].parse().unwrap()).collect();
        assert_eq!(years[0], years[1]);
        assert_eq!(years[1], years[2], "首日应取 3 次");
        assert_eq!(years[3], years[2] + 1, "之后每天（此处每年）取 1 次");
        assert_eq!(years[7], years[2] + 5);
    }

    #[test]
    fn impossible_schedule_is_flagged() {
        let res = check_cron("0 0 31 2 *");
        assert!(res.valid);
        assert!(res.next_runs.is_empty());
        assert!(res.hint.contains("永远不会触发"), "hint={}", res.hint);
    }

}
