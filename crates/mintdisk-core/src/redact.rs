use std::path::Path;

/// 脱敏路径：将当前用户主目录前缀替换为 `~`，避免在日志和导出排障报告中暴露系统用户名。
pub fn redact_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    redact_home_in_str(&raw, dirs::home_dir().as_deref())
}

/// 脱敏任意日志文本：替换主目录前缀并遮蔽常见凭据、Token 与 URL 账号密码片段。
pub fn redact_text(input: &str) -> String {
    let after_home = redact_home_in_str(input, dirs::home_dir().as_deref());
    let after_url = redact_url_userinfo(&after_home);
    let after_kv = redact_key_value_secrets(&after_url);
    redact_known_token_prefixes(&after_kv)
}

fn redact_home_in_str(input: &str, home: Option<&Path>) -> String {
    let Some(home_path) = home else {
        return input.to_string();
    };
    let home_str = home_path.to_string_lossy();
    let trimmed = home_str.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() || trimmed.len() <= 1 {
        return input.to_string();
    }

    let mut out = input.replace(trimmed, "~");
    // 同时处理 Windows 反斜杠在日志中可能被转成正斜杠的形式
    if trimmed.contains('\\') {
        let forward = trimmed.replace('\\', "/");
        out = out.replace(&forward, "~");
    }
    out
}

fn redact_url_userinfo(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(scheme_pos) = rest.find("://") {
        let after_scheme_idx = scheme_pos + 3;
        result.push_str(&rest[..after_scheme_idx]);
        let after_scheme = &rest[after_scheme_idx..];

        // 在当前 URL authority 段内查找 `@`（早于空白或 `/`）
        let authority_end = after_scheme
            .find(|c: char| c.is_whitespace() || c == '/' || c == '?' || c == '#')
            .unwrap_or(after_scheme.len());
        let authority = &after_scheme[..authority_end];

        if let Some(at_pos) = authority.rfind('@') {
            result.push_str("[REDACTED]@");
            result.push_str(&authority[at_pos + 1..]);
        } else {
            result.push_str(authority);
        }

        rest = &after_scheme[authority_end..];
    }

    result.push_str(rest);
    result
}

fn redact_key_value_secrets(input: &str) -> String {
    const SENSITIVE_KEYS: &[&str] = &[
        "authorization:",
        "bearer ",
        "password=",
        "passwd=",
        "secret=",
        "token=",
        "api_key=",
        "apikey=",
        "access_token=",
        "refresh_token=",
    ];

    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let lower = input.to_ascii_lowercase();
    let mut i = 0;

    while i < bytes.len() {
        let slice_lower = &lower[i..];
        let matched = SENSITIVE_KEYS
            .iter()
            .find(|&&key| slice_lower.starts_with(key));

        if let Some(&key) = matched {
            let key_len = key.len();
            out.push_str(&input[i..i + key_len]);
            i += key_len;

            // 跳过紧随其后的空格或引号
            while i < bytes.len() && matches!(bytes[i], b' ' | b'"' | b'\'') {
                out.push(bytes[i] as char);
                i += 1;
            }
            // 如果是 `Authorization: Bearer xxx`，保留 Bearer 标签本身
            if key == "authorization:" && lower[i..].starts_with("bearer ") {
                out.push_str(&input[i..i + 7]);
                i += 7;
            }

            let value_start = i;
            while i < bytes.len()
                && !matches!(
                    bytes[i],
                    b' ' | b'\t' | b'\r' | b'\n' | b'&' | b';' | b',' | b'"' | b'\'' | b')' | b']'
                )
            {
                i += 1;
            }
            if i > value_start {
                out.push_str("[REDACTED]");
            }
        } else if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    out
}

fn redact_known_token_prefixes(input: &str) -> String {
    const PREFIXES: &[&str] = &["ghp_", "gho_", "ghu_", "ghs_", "github_pat_", "sk-", "AKIA"];

    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let rest = &input[i..];
        let matched = PREFIXES.iter().find(|&&prefix| rest.starts_with(prefix));

        if let Some(&prefix) = matched {
            // 确保前缀出现在词边界（避免误伤普通英文单词中间的子串）
            let at_boundary = i == 0
                || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_';
            let tail_start = i + prefix.len();
            let mut end = tail_start;
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'_' | b'-'))
            {
                end += 1;
            }
            if at_boundary && end.saturating_sub(tail_start) >= 8 {
                out.push_str(prefix);
                out.push_str("[REDACTED]");
                i = end;
                continue;
            }
        }

        if let Some(ch) = rest.chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_home_directory_and_secrets() {
        let fake_home = Path::new("/Users/alice");
        let path_out = redact_home_in_str("/Users/alice/Documents/work", Some(fake_home));
        assert_eq!(path_out, "~/Documents/work");

        let secret_msg = "Authorization: Bearer abc123456789 token=mysecret99 https://user:p4ss@example.com/path ghp_1234567890abcdef";
        let sanitized = redact_text(secret_msg);
        assert!(!sanitized.contains("abc123456789"));
        assert!(!sanitized.contains("mysecret99"));
        assert!(!sanitized.contains("p4ss"));
        assert!(!sanitized.contains("1234567890abcdef"));
        assert!(sanitized.contains("https://[REDACTED]@example.com/path"));
        assert!(sanitized.contains("ghp_[REDACTED]"));
    }
}
