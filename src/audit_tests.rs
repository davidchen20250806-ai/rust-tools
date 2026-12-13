//! 跨模块语义抽查：断言「算得对 / 生成得对」，而不是「接口有返回」。
//!
//! 背景：cron 工具曾出现「能跑通但结果错」的问题，这里对其它工具做同样的检查。
use crate::converters;
use crate::generators;
use crate::models::*;
use crate::system;
use crate::utils;
use serde_json::json;

fn luhn_ok(number: &str) -> bool {
    let digits: Vec<u32> = number.chars().filter_map(|c| c.to_digit(10)).collect();
    let mut sum = 0;
    for (i, d) in digits.iter().rev().enumerate() {
        let mut v = *d;
        if i % 2 == 1 {
            v *= 2;
            if v > 9 {
                v -= 9;
            }
        }
        sum += v;
    }
    sum % 10 == 0
}

// ---------------------------------------------------------------- 哈希 / 编码
#[test]
fn md5_known_vectors() {
    let r = utils::calculate_md5("hello");
    assert_eq!(r.md5_32_lower, "5d41402abc4b2a76b9719d911017c592");
    assert_eq!(r.md5_32_upper, "5D41402ABC4B2A76B9719D911017C592");
    assert_eq!(r.md5_16_lower, "bc4b2a76b9719d91");
    assert_eq!(
        utils::calculate_md5("").md5_32_lower,
        "d41d8cd98f00b204e9800998ecf8427e"
    );
}

#[test]
fn base64_roundtrip() {
    assert_eq!(utils::process_base64("hello", "encode"), "aGVsbG8=");
    assert_eq!(utils::process_base64("aGVsbG8=", "decode"), "hello");
    let src = "你好 🦀";
    let enc = utils::process_base64(src, "encode");
    assert_eq!(utils::process_base64(&enc, "decode"), src, "中文/emoji 往返失败");
}

#[test]
fn json_pretty_and_minify() {
    let (pretty, min, err) = utils::process_json(r#"{"b":1,"a":[1,2]}"#);
    assert!(err.is_none(), "{err:?}");
    assert!(pretty.contains('\n'), "pretty 没有换行");
    assert_eq!(min, r#"{"a":[1,2],"b":1}"#);
    let (_, _, err) = utils::process_json("{bad");
    assert!(err.is_some(), "非法 JSON 应该报错");
}

#[test]
fn url_encode_and_parse() {
    let (encoded, decoded, proto, host, path, params) = utils::process_url("https://example.com/a b?x=1&y=2");
    assert_eq!(encoded, "https%3A%2F%2Fexample.com%2Fa%20b%3Fx%3D1%26y%3D2");
    assert_eq!(decoded, "https://example.com/a b?x=1&y=2");
    assert_eq!(proto, "https");
    assert_eq!(host, "example.com");
    assert_eq!(path, "/a b");
    assert_eq!(params.len(), 2, "{params:?}");
}

#[test]
fn escape_modes() {
    assert_eq!(utils::process_escape("<a&b>", "html_enc"), "&lt;a&amp;b&gt;");
    assert_eq!(utils::process_escape("&lt;a&gt;", "html_dec"), "<a>");
    assert_eq!(utils::process_escape("a\"b", "json_enc"), "a\\\"b");
    assert_eq!(utils::process_escape("a\\nb", "json_dec"), "a\nb");
}

#[test]
fn case_conversions() {
    use converters::convert_case;
    assert_eq!(convert_case("hello world", "camel"), "helloWorld");
    assert_eq!(convert_case("hello_world", "pascal"), "HelloWorld");
    assert_eq!(convert_case("HelloWorld", "snake"), "hello_world");
    assert_eq!(convert_case("hello world", "kebab"), "hello-world");
    assert_eq!(convert_case("hello world", "constant"), "HELLO_WORLD");
}

// ---------------------------------------------------------------- 计算类
#[test]
fn subnet_math_is_correct() {
    let r = utils::calculate_subnet("192.168.1.10", 24);
    assert!(r.valid, "subnet 解析失败: network={}", r.network);
    assert_eq!(r.mask, "255.255.255.0");
    assert_eq!(r.wildcard, "0.0.0.255");
    assert_eq!(r.network, "192.168.1.0");
    assert_eq!(r.broadcast, "192.168.1.255");
    assert_eq!(r.first_ip, "192.168.1.1");
    assert_eq!(r.last_ip, "192.168.1.254");
    assert_eq!(r.total_hosts, 256);
    assert_eq!(r.usable_hosts, 254);

    let r = utils::calculate_subnet("10.0.0.5", 30);
    assert_eq!(r.network, "10.0.0.4");
    assert_eq!(r.broadcast, "10.0.0.7");
    assert_eq!(r.usable_hosts, 2);

    let r = utils::calculate_subnet("1.2.3.4", 32);
    assert_eq!(r.network, "1.2.3.4");
    assert_eq!(r.total_hosts, 1);
    assert_eq!(r.usable_hosts, 1, "/32 就是主机本身，可用数应为 1");

    let r = utils::calculate_subnet("10.0.0.0", 31);
    assert_eq!(r.total_hosts, 2);
    assert_eq!(r.usable_hosts, 2, "RFC 3021 点对点，/31 两个地址都可用");
}

#[test]
fn ipv6_subnet_does_not_panic() {
    // 原实现用 32 - prefix 计算主机位，IPv6 会下溢
    let r = utils::calculate_subnet("2001:db8::", 64);
    assert!(r.valid);
    assert_eq!(r.total_hosts, u64::MAX, "2^64 已超出 u64，应饱和到最大值");

    let r = utils::calculate_subnet("2001:db8::1", 128);
    assert!(r.valid);
    assert_eq!(r.total_hosts, 1);
    assert_eq!(r.usable_hosts, 1);
}

#[test]
fn unit_conversions_are_exact() {
    let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
    assert!(near(converters::convert_unit(1.0, "storage", "GB", "MB").result, 1024.0));
    assert!(near(converters::convert_unit(2048.0, "storage", "MB", "GB").result, 2.0));
    assert!(near(converters::convert_unit(1.0, "storage", "TB", "GB").result, 1024.0));
    assert!(near(converters::convert_unit(2.0, "time", "h", "m").result, 120.0));
    assert!(near(converters::convert_unit(1500.0, "time", "ms", "s").result, 1.5));
    assert!(near(converters::convert_unit(1.0, "time", "d", "s").result, 86400.0));
}

#[test]
fn color_conversion_roundtrips() {
    let r = utils::convert_color("#FF0000");
    assert!(r.valid);
    assert_eq!(r.hex.to_lowercase(), "#ff0000");
    assert!(r.rgb.contains("255"), "rgb={}", r.rgb);

    let r = utils::convert_color("rgb(0, 128, 255)");
    assert!(r.valid, "应该支持 rgb() 输入");
    assert_eq!(r.hex.to_lowercase(), "#0080ff");

    assert!(!utils::convert_color("not-a-color").valid);
}

#[test]
fn date_conversion_is_correct() {
    let r = utils::parse_date("1700000000");
    assert!(r.valid, "{:?}", r.error);
    assert_eq!(r.unix_sec, 1700000000);
    assert_eq!(r.unix_milli, 1700000000000);
    assert!(r.iso_8601.starts_with("2023-11-14T22:13:20"), "{}", r.iso_8601);

    let r = utils::parse_date("0");
    assert_eq!(r.unix_sec, 0);
    assert!(r.iso_8601.starts_with("1970-01-01T00:00:00"), "{}", r.iso_8601);

    assert!(!utils::parse_date("definitely-not-a-date").valid);
}

#[test]
fn uuid_v4_format() {
    let uuids = utils::generate_uuids(UuidConfig {
        count: 5,
        hyphens: true,
        uppercase: false,
    });
    assert_eq!(uuids.len(), 5);
    for u in &uuids {
        let lens: Vec<usize> = u.split('-').map(|p| p.len()).collect();
        assert_eq!(lens, vec![8, 4, 4, 4, 12], "{u}");
        assert_eq!(&u[14..15], "4", "不是 v4: {u}");
        assert!(matches!(&u[19..20], "8" | "9" | "a" | "b"), "variant 错误: {u}");
    }

    let simple = utils::generate_uuids(UuidConfig {
        count: 1,
        hyphens: false,
        uppercase: true,
    });
    assert_eq!(simple[0].len(), 32);
    assert!(simple[0].chars().all(|c| c.is_ascii_hexdigit() && !c.is_lowercase()));
}

#[test]
fn token_and_password_respect_flags() {
    let t = utils::generate_token(64, true, false, false, false);
    assert_eq!(t.chars().count(), 64);
    assert!(t.chars().all(|c| c.is_ascii_uppercase()), "包含非大写字符: {t}");

    let t = utils::generate_token(32, false, false, false, true);
    assert!(t.chars().all(|c| "!@#$%^&*()_+-=[]{}|;:,.<>?".contains(c)));

    let p = utils::generate_password_strong(24, true, true, true, true);
    assert_eq!(p.chars().count(), 24);
}

#[test]
fn credit_cards_pass_luhn() {
    for (issuer, prefix_ok) in [
        ("visa", (|n: &str| n.starts_with('4')) as fn(&str) -> bool),
        ("mastercard", |n: &str| n.starts_with('5') || n.starts_with('2')),
        ("amex", |n: &str| n.starts_with("34") || n.starts_with("37")),
        ("discover", |n: &str| n.starts_with("6011")),
    ] {
        let cards = generators::generate_credit_cards(20, issuer);
        assert_eq!(cards.len(), 20);
        for c in &cards {
            assert!(luhn_ok(&c.number), "{issuer} Luhn 失败: {}", c.number);
            assert!(prefix_ok(&c.number), "{issuer} 前缀错: {}", c.number);
            assert_eq!(
                c.number.len(),
                if issuer == "amex" { 15 } else { 16 },
                "{issuer} 长度错: {}",
                c.number
            );
        }
    }
}

#[test]
fn lorem_word_count() {
    let text = generators::generate_lorem(12, "words");
    assert_eq!(text.split_whitespace().count(), 12, "{text}");
    let text = generators::generate_lorem(5, "sentences");
    assert!(text.ends_with('.'), "{text}");
}

#[test]
fn fake_users_have_all_fields() {
    let users = generators::generate_fake_users(10, "zh");
    assert_eq!(users.len(), 10);
    for u in &users {
        assert!(!u.name.trim().is_empty());
        assert!(u.email.contains('@'), "{}", u.email);
        assert!(!u.phone.trim().is_empty());
    }
}

// ---------------------------------------------------------------- 解析类
#[test]
fn jwt_is_decoded() {
    use base64::{engine::general_purpose, Engine as _};
    let enc = |s: &str| {
        general_purpose::URL_SAFE_NO_PAD.encode(s)
    };
    let token = format!(
        "{}.{}.{}",
        enc(r#"{"alg":"HS256","typ":"JWT"}"#),
        enc(r#"{"sub":"123","name":"测试"}"#),
        "sig"
    );
    let r = utils::parse_jwt(&token);
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(r.header.contains("HS256"), "{}", r.header);
    assert!(r.payload.contains("测试"), "{}", r.payload);
    assert!(utils::parse_jwt("a.b").error.is_some());
}

#[test]
fn regex_test_and_build() {
    let r = utils::test_regex(r"\d+", "a1b22c333");
    assert!(r.error.is_none());
    assert_eq!(r.count, 3, "{:?}", r.matches);
    assert_eq!(r.matches, vec!["1", "22", "333"]);

    assert!(utils::test_regex("(", "x").error.is_some(), "非法正则应报错");

    // 内置邮箱正则要能匹配常见邮箱、拒绝缺 @ 的串
    let email = utils::get_common_regex("email");
    assert_eq!(utils::test_regex(email, "a.b@example.com").count, 1, "{email}");
    assert_eq!(utils::test_regex(email, "not-an-email").count, 0, "{email}");
}

#[test]
fn yaml_toml_roundtrip() {
    let (toml, err) = utils::yaml_to_toml("name: test\nport: 8080\n");
    assert!(err.is_empty(), "{err}");
    assert!(toml.contains("name = \"test\""), "{toml}");
    assert!(toml.contains("port = 8080"), "{toml}");

    let (yaml, err) = utils::toml_to_yaml(&toml);
    assert!(err.is_empty(), "{err}");
    assert!(yaml.contains("name: test"), "{yaml}");
}

#[test]
fn sql_format_uppercases_keywords() {
    let out = utils::format_sql("select id, name from users where age > 18 order by id");
    assert!(out.contains("SELECT"), "{out}");
    assert!(out.contains("FROM"), "{out}");
    assert!(out.contains("WHERE"), "{out}");
    assert!(out.contains("ORDER BY"), "{out}");
}

// ---------------------------------------------------------------- 命令生成
#[test]
fn chmod_and_git_commands() {
    let r = system::calculate_chmod("755", "deploy.sh");
    assert!(r.valid);
    assert_eq!(r.command, "chmod 755 deploy.sh");
    assert!(!system::calculate_chmod("999", "x").valid, "787 以外的八进制应拒绝");
    assert!(!system::calculate_chmod("77", "x").valid, "两位应拒绝");

    let r = system::generate_git_cmd("tag", "v1.2.3", "发布 v1.2.3", "main");
    assert!(r.command.contains("git tag -a v1.2.3"), "{}", r.command);
    assert!(r.command.contains("发布 v1.2.3"), "{}", r.command);
    assert!(r.command.contains("git push origin v1.2.3"), "{}", r.command);
    // 未实现的动作不应默默返回错误命令
    assert_eq!(system::generate_git_cmd("nope", "", "", "").command, "git help");
}

#[test]
fn dockerfile_and_curl() {
    let stage: DockerfileStage = serde_json::from_value(json!({
        "image": "rust:1.75",
        "as": "builder",
        "run": "cargo build --release",
        "cmd": "./app"
    }))
    .unwrap();
    let df = system::generate_dockerfile(&[stage]);
    assert!(df.contains("FROM rust:1.75 AS builder"), "{df}");
    assert!(df.contains("RUN cargo build --release"), "{df}");
    assert!(df.contains("CMD"), "{df}");

    let c = system::generate_curl("POST", "https://api.example.com/v1", "Content-Type: application/json", r#"{"a":1}"#);
    assert!(c.command.contains("-X POST"), "{}", c.command);
    assert!(c.command.contains("https://api.example.com/v1"), "{}", c.command);
    assert!(c.command.contains("Content-Type"), "{}", c.command);
}

#[test]
fn nginx_config_contains_core_directives() {
    let req: NginxRequest = serde_json::from_value(json!({
        "domain": "example.com",
        "port": 8080,
        "root": "/var/www/html",
        "locations": [],
        "upstream": "",
        "https": false,
        "force_https": false,
        "ssl_cert": "",
        "ssl_key": "",
        "gzip": true,
        "client_max_body_size": "10m",
        "keepalive_timeout": "65",
        "proxy_connect_timeout": "",
        "proxy_read_timeout": "",
        "proxy_send_timeout": ""
    }))
    .unwrap();
    let conf = utils::generate_nginx_config(&req);
    for needle in ["server {", "listen 8080", "server_name example.com", "root /var/www/html", "gzip on"] {
        assert!(conf.contains(needle), "缺少 {needle}:\n{conf}");
    }
}

#[test]
fn k8s_yaml_is_structured() {
    let req: K8sRequest = serde_json::from_value(json!({
        "kind": "Deployment",
        "name": "demo",
        "namespace": "prod",
        "image": "nginx:1.25",
        "replicas": 3,
        "port": 80,
        "targetPort": 8080,
        "serviceType": "ClusterIP",
        "ingressHost": "demo.example.com",
        "ingressPath": "/",
        "pullPolicy": "IfNotPresent",
        "cpuLimit": "500m",
        "memoryLimit": "512Mi",
        "cpuRequest": "100m",
        "memoryRequest": "128Mi",
        "env": [],
        "schedule": "*/5 * * * *",
        "restartPolicy": "Always"
    }))
    .unwrap();
    let yaml = generate_k8s_yaml(&req);
    for needle in ["apiVersion", "kind: Deployment", "name: demo", "namespace: prod", "image: nginx:1.25", "replicas: 3"] {
        assert!(yaml.contains(needle), "缺少 {needle}:\n{yaml}");
    }
}

#[test]
fn tar_and_sed_commands() {
    let t = system::generate_tar("create", "gzip", true, "backup.tar.gz", "/var/www");
    assert!(t.command.contains("tar -czv"), "{}", t.command);
    assert!(t.command.contains("backup.tar.gz"), "{}", t.command);
    assert!(t.command.contains("/var/www"), "{}", t.command);

    let s = system::generate_sed("substitute", "foo", "bar", "g", false, "app.conf");
    assert!(s.command.contains("sed"), "{}", s.command);
    assert!(s.command.contains("s/foo/bar/g"), "{}", s.command);
    assert!(s.command.contains("app.conf"), "{}", s.command);
}

#[test]
fn qrcode_and_diff() {
    let svg = utils::generate_qr("https://example.com").expect("二维码生成失败");
    assert!(svg.contains("<svg"), "二维码不是 SVG: {}", &svg[..80.min(svg.len())]);

    let d = utils::compute_diff("a\nb\n", "a\nc\n");
    let tags: Vec<&str> = d.chunks.iter().map(|c| c.tag.as_str()).collect();
    assert!(tags.contains(&"delete"), "{tags:?}");
    assert!(tags.contains(&"insert"), "{tags:?}");

    let same = utils::compute_diff("same\n", "same\n");
    assert!(
        same.chunks.iter().all(|c| c.tag == "equal"),
        "{:?}",
        same.chunks.iter().map(|c| &c.tag).collect::<Vec<_>>()
    );
}

#[test]
fn more_shell_generators() {
    let req: FindRequest = serde_json::from_value(json!({
        "path": "/var/log", "name": "*.log", "iname": false, "target_type": "f",
        "size": "", "mtime": "", "empty": false, "exec": ""
    }))
    .unwrap();
    let r = system::generate_find(&req);
    assert!(r.command.contains("find \"/var/log\""), "{}", r.command);
    assert!(r.command.contains("-name \"*.log\""), "{}", r.command);

    let r = system::generate_systemctl("restart", "nginx", false, false, false, false);
    assert!(r.command.contains("systemctl restart nginx"), "{}", r.command);
    // --now 只对 enable/disable/mask 生效
    let r = system::generate_systemctl("enable", "nginx", false, true, false, false);
    assert!(r.command.contains("--now"), "{}", r.command);
    assert!(r.command.contains("nginx"), "{}", r.command);

    let req: GitRequest = serde_json::from_value(json!({
        "cmd": "push", "target": "", "msg": "", "remote": "origin", "branch": "main",
        "opt_force": false, "opt_rebase": false, "opt_all": false, "opt_amend": false,
        "opt_hard": false, "opt_new_branch": false, "opt_tags": false,
        "opt_oneline": false, "opt_graph": false
    }))
    .unwrap();
    let r = system::generate_git(&req);
    assert!(r.command.contains("git push"), "{}", r.command);

    let req: TcpdumpRequest = serde_json::from_value(json!({
        "interface": "eth0", "protocol": "tcp", "host": "10.0.0.1", "port": "80",
        "verbose": false, "ascii": false, "hex": false, "write_file": "", "count": "10"
    }))
    .unwrap();
    let r = system::generate_tcpdump(&req);
    assert_eq!(r.command, "tcpdump -i eth0 -c 10 tcp and host 10.0.0.1 and port 80");

    let req: AnsibleRequest = serde_json::from_value(json!({})).unwrap();
    let yaml = generate_ansible_yaml(&req);
    assert!(yaml.contains("hosts:"), "{}", yaml);
    assert!(yaml.contains("tasks:"), "{}", yaml);
}


#[test]
fn tcpdump_command_is_valid() {
    // 用户的真实输入：protocol=tcp, host=192.168.2.99, port=all, count=100
    let req: TcpdumpRequest = serde_json::from_value(json!({
        "interface": "eth0", "protocol": "tcp", "host": "192.168.2.99", "port": "all",
        "verbose": false, "ascii": false, "hex": false, "write_file": "", "count": "100"
    }))
    .unwrap();
    let cmd = system::generate_tcpdump(&req).command;
    // 选项在前、过滤表达式在后；不能出现 "port all"；不能写 "tcp host x"
    assert_eq!(cmd, "tcpdump -i eth0 -c 100 tcp and host 192.168.2.99");

    // 只有端口
    let req: TcpdumpRequest = serde_json::from_value(json!({
        "interface": "eth0", "protocol": "all", "host": "", "port": "443",
        "verbose": false, "ascii": false, "hex": false, "write_file": "", "count": ""
    }))
    .unwrap();
    assert_eq!(system::generate_tcpdump(&req).command, "tcpdump -i eth0 port 443");

    // 完全没有过滤条件时，命令行以选项结尾
    let req: TcpdumpRequest = serde_json::from_value(json!({
        "interface": "any", "protocol": "all", "host": "", "port": "",
        "verbose": true, "ascii": false, "hex": false, "write_file": "cap.pcap", "count": "5"
    }))
    .unwrap();
    assert_eq!(system::generate_tcpdump(&req).command, "tcpdump -i any -v -w cap.pcap -c 5");

    // 若本机 tcpdump 能编译过滤器（需权限），再让 libpcap 校验一次语法
    for filter in ["tcp and host 192.168.2.99", "port 443", "tcp and port 80"] {
        if let Ok(out) = std::process::Command::new("tcpdump").args(["-d", filter]).output() {
            let err = String::from_utf8_lossy(&out.stderr);
            // 沙箱/无权限时无法创建设备，跳过
            if !err.contains("Operation not permitted") && !err.contains("Permission denied") {
                assert!(out.status.success(), "tcpdump 拒绝过滤器 {:?}: {}", filter, err);
            }
        }
    }
}

#[test]
fn common_regex_templates_are_correct() {
    let cases: [(&str, &[(&str, usize)]); 9] = [
        ("email", &[("a.b+tag@example.com", 1), ("not-an-email", 0), ("a@b", 0)]),
        ("phone_cn", &[("13800138000", 1), ("12800138000", 0), ("1380013800", 0)]),
        ("id_cn", &[("11010519491231002X", 1), ("11010519491231002", 0), ("01010519491231002X", 0)]),
        ("ipv4", &[
            ("192.168.2.1", 1),
            ("255.255.255.255", 1),
            ("0.0.0.0", 1),
            ("192.168.2.256", 0),
            ("01.2.3.4", 0),
            ("1.2.3", 0),
        ]),
        ("url", &[("https://example.com/a?b=1", 1), ("http://a.b", 1), ("ftp://x", 0)]),
        ("date", &[("2024-02-29", 1), ("2024-13-01", 0), ("2024-1-1", 0)]),
        ("hex_color", &[("#fff", 1), ("#A1B2C3", 1), ("fff", 1), ("#ggg", 0)]),
        ("chinese", &[("中文测试", 1), ("abc中文", 0)]),
        ("html_tag", &[("<div>", 1), ("<a href=\"x\">", 1), ("div", 0)]),
    ];
    for (key, samples) in cases {
        let pattern = utils::get_common_regex(key);
        assert!(!pattern.is_empty(), "{key} 模板为空");
        for (text, expect) in samples {
            let r = utils::test_regex(pattern, text);
            assert!(r.error.is_none(), "{key} 正则无法编译: {:?}", r.error);
            assert_eq!(r.count, *expect, "{key} 对 {text:?} 期望 {expect} 个匹配，实际 {}（pattern={pattern}）", r.count);
        }
    }
    // 面板里所有选项都必须有模板
    for key in ["email", "phone_cn", "id_cn", "ipv4", "url", "date", "password", "hex_color", "chinese", "html_tag"] {
        assert!(!utils::get_common_regex(key).is_empty(), "{key} 缺少模板");
    }
}
