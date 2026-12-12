use crate::models::*;

pub fn convert_case(text: &str, mode: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        return String::new();
    }

    let mut words = Vec::new();
    let mut current_word = String::new();

    for (i, c) in text.chars().enumerate() {
        if c == ' ' || c == '_' || c == '-' {
            if !current_word.is_empty() {
                words.push(current_word);
                current_word = String::new();
            }
        } else if c.is_uppercase() {
            if !current_word.is_empty() {
                let prev = text.chars().nth(i - 1).unwrap_or(' ');
                if !prev.is_uppercase() {
                    words.push(current_word);
                    current_word = String::new();
                }
            }
            current_word.push(c);
        } else {
            current_word.push(c);
        }
    }
    if !current_word.is_empty() {
        words.push(current_word);
    }

    let words: Vec<String> = words.into_iter().map(|w| w.to_lowercase()).collect();

    match mode {
        "camel" => {
            let mut res = String::new();
            for (i, w) in words.iter().enumerate() {
                if i == 0 {
                    res.push_str(w);
                } else {
                    res.push_str(&capitalize(w));
                }
            }
            res
        }
        "pascal" => words.iter().map(|w| capitalize(w)).collect(),
        "snake" => words.join("_"),
        "kebab" => words.join("-"),
        "constant" => words.join("_").to_uppercase(),
        "upper" => text.to_uppercase(),
        "lower" => text.to_lowercase(),
        _ => text.to_string(),
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        None => String::new(),
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
    }
}

pub fn convert_unit(value: f64, type_: &str, from: &str, to: &str) -> UnitResponse {
    let mut result = value;

    if type_ == "storage" {
        let to_bytes = |v: f64, u: &str| match u {
            "B" => v,
            "KB" => v * 1024.0,
            "MB" => v * 1024.0 * 1024.0,
            "GB" => v * 1024.0 * 1024.0 * 1024.0,
            "TB" => v * 1024.0 * 1024.0 * 1024.0 * 1024.0,
            "PB" => v * 1024.0 * 1024.0 * 1024.0 * 1024.0 * 1024.0,
            _ => v,
        };
        let from_bytes = |v: f64, u: &str| match u {
            "B" => v,
            "KB" => v / 1024.0,
            "MB" => v / (1024.0 * 1024.0),
            "GB" => v / (1024.0 * 1024.0 * 1024.0),
            "TB" => v / (1024.0 * 1024.0 * 1024.0 * 1024.0),
            "PB" => v / (1024.0 * 1024.0 * 1024.0 * 1024.0 * 1024.0),
            _ => v,
        };

        let bytes = to_bytes(value, from);
        result = from_bytes(bytes, to);
    } else if type_ == "time" {
        let to_sec = |v: f64, u: &str| match u {
            "ms" => v / 1000.0,
            "s" => v,
            "m" => v * 60.0,
            "h" => v * 3600.0,
            "d" => v * 86400.0,
            _ => v,
        };
        let from_sec = |v: f64, u: &str| match u {
            "ms" => v * 1000.0,
            "s" => v,
            "m" => v / 60.0,
            "h" => v / 3600.0,
            "d" => v / 86400.0,
            _ => v,
        };

        let secs = to_sec(value, from);
        result = from_sec(secs, to);
    }

    UnitResponse {
        result,
        value,
        from: from.to_string(),
        to: to.to_string(),
        type_: type_.to_string(),
    }
}

/// 把源码打包成可通过 eval 还原的片段。
///
/// 不要再用 `String.fromCodePoint(...)` 展开：V8 对函数调用的参数个数上限是 65535，
/// 超过就直接是语法错误（SyntaxError），几万字符的脚本根本跑不起来。
/// 这里改成 Base64（UTF-8）+ TextDecoder 还原，没有参数数量限制，体积约 1.34 倍。
pub fn obfuscate_js(js: &str) -> String {
    use base64::{engine::general_purpose, Engine as _};
    let encoded = general_purpose::STANDARD.encode(js.as_bytes());
    format!(
        "(function(){{var s=atob(\"{}\"),b=new Uint8Array(s.length);for(var i=0;i<s.length;i++)b[i]=s.charCodeAt(i);(0,eval)(new TextDecoder().decode(b));}})();",
        encoded
    )
}

#[cfg(test)]
mod js_enc_tests {
    use super::*;
    use base64::engine::general_purpose;
    use base64::Engine as _;

    fn packed_source(packed: &str) -> String {
        let start = packed.find("atob(\"").expect("输出里没有 atob") + 6;
        let end = start + packed[start..].find('"').unwrap();
        String::from_utf8(general_purpose::STANDARD.decode(&packed[start..end]).unwrap()).unwrap()
    }

    #[test]
    fn roundtrips_unicode_source() {
        let src = "function hello(name) {\n  console.log(`你好, ${name} 🦀`);\n}\nhello('世界');\n";
        let packed = obfuscate_js(src);
        assert!(packed.starts_with("(function(){var s=atob(\""));
        assert!(!packed.contains("hello"), "源码不应明文出现");
        assert_eq!(packed_source(&packed), src);
    }

    #[test]
    fn handles_large_source_without_argument_limit() {
        // 旧实现把每个字符都做成 fromCodePoint 的参数，>65535 个直接语法错误
        let src = "var counter1234 = 1;\n".repeat(6000);
        assert!(src.chars().count() > 65535);
        let packed = obfuscate_js(&src);
        assert!(
            packed.len() < src.len() * 2,
            "体积膨胀过多: {} -> {}",
            src.len(),
            packed.len()
        );
        assert_eq!(packed_source(&packed), src);
    }

}
