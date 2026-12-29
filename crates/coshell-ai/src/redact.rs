//! Mask secrets in terminal output before it is sent to an AI provider.

use std::sync::LazyLock;

use regex::Regex;

/// Replacement shown instead of a secret.
pub const MASK: &str = "••••••••";

struct Rule {
    re: Regex,
    /// Where the secret is: 0 = the whole match, otherwise the first capture group that matched.
    group: usize,
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let r = |p: &str, group| Rule { re: Regex::new(p).expect("valid redaction regex"), group };
    vec![
        // PEM private key blocks; one cut short (a line limit) is masked to the end.
        r(r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY(?: BLOCK)?-----.*?(?:-----END [A-Z ]*PRIVATE KEY(?: BLOCK)?-----|\z)", 0),
        // The beginning may have scrolled beyond the attachment boundary.
        r(r"(?s)\A.*?-----END [A-Z ]*PRIVATE KEY(?: BLOCK)?-----", 0),
        // Also cover interior PEM rows when both delimiters are outside the selection, indented
        // as in YAML too.
        r(r"(?m)^[ \t]*([A-Za-z0-9+/]{64,}={0,2})[ \t]*\r?$", 1),
        // NAME=value / NAME: value / "name": "value" for secret-looking names; a quoted value
        // is taken whole, spaces and all.
        r(
            r#"(?i)\b[A-Z0-9_-]*(?:PASSWORD|PASSWD|PWD|SECRET|TOKEN|API[_-]?KEY|ACCESS[_-]?KEY|PRIVATE[_-]?KEY|CREDENTIALS?)[A-Z0-9_-]*["']?\s*[=:]\s*(?:"([^"\n]+)"|'([^'\n]+)'|([^\s"',}]+))"#,
            1,
        ),
        // Secrets given as an option: `--password x`, `mysql -pX`.
        r(r"(?i)--(?:password|passwd|token|secret|api-key)(?:=|\s+)(\S+)", 1),
        r(r"(?i)\bmysql\w*\b[^|;\n]*?\s-p(\S+)", 1),
        // Authorization headers.
        r(r"(?i)\b(?:authorization:\s*(?:bearer|basic|token)|bearer)\s+([A-Za-z0-9._~+/=-]{8,})", 1),
        // Provider keys / tokens.
        r(r"\bsk-(?:ant-|proj-|live-|test-)?[A-Za-z0-9_-]{8,}", 0),
        r(r"\b[sr]k_(?:live|test)_[A-Za-z0-9]{8,}", 0),
        r(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b", 0),
        r(r"\bgh[pousr]_[A-Za-z0-9]{20,}\b", 0),
        r(r"\bgithub_pat_[A-Za-z0-9_]{20,}", 0),
        r(r"\bglpat-[A-Za-z0-9_-]{16,}", 0),
        r(r"\bAIza[0-9A-Za-z_-]{30,}", 0),
        r(r"\bxox[abprs]-[A-Za-z0-9-]{10,}\b", 0),
        // Signed tokens (JWT): three base64url parts.
        r(r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}", 0),
        // URL credentials: scheme://user:pass@host, with or without a user.
        r(r"\b[a-z][a-z0-9+.-]*://[^\s:/@]*:([^\s@/]+)@", 1),
    ]
});

/// Returns the masked text and how many secrets were replaced.
pub fn mask(text: &str) -> (String, usize) {
    let mut out = text.to_string();
    let mut count = 0;
    for rule in RULES.iter() {
        let mut ranges: Vec<(usize, usize)> = rule
            .re
            .captures_iter(&out)
            .filter_map(|c| if rule.group == 0 { c.get(0) } else { c.iter().skip(1).flatten().next() }.map(|m| (m.start(), m.end())))
            .filter(|(s, e)| out[*s..*e] != *MASK)
            .collect();
        count += ranges.len();
        ranges.reverse();
        for (s, e) in ranges {
            out.replace_range(s..e, MASK);
        }
    }
    (out, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_partial_key_output() {
        let tail = format!("fragment\n-----END {}-----\nok", "PRIVATE KEY");
        assert_eq!(mask(&tail).0, format!("{MASK}\nok"));
        assert_eq!(mask(&"A".repeat(64)).0, MASK);
        assert_eq!(mask(&format!("  key: |\n    {}\n", "A".repeat(64))).0, format!("  key: |\n    {MASK}\n"));
        let pgp = format!("-----BEGIN PGP {0} BLOCK-----\n\nlQOY\n=x1\n-----END PGP {0} BLOCK-----\nok", "PRIVATE KEY");
        assert_eq!(mask(&pgp).0, format!("{MASK}\nok"));
    }

    #[test]
    fn masks_common_secrets() {
        let input = "APP_ENV=production\nDB_PASSWORD=pr0d-Sup3r\nAPI_TOKEN=sk-live-9f8a7b6c5d\nexport AWS_ACCESS_KEY_ID=AKIAABCDEFGHIJKLMNOP\ncurl -H 'Authorization: Bearer abcdefgh12345678' https://x\ngit clone https://bob:hunter22@github.com/x\n";
        let (out, n) = mask(input);
        assert!(out.contains("APP_ENV=production"), "non-secret kept");
        for secret in ["pr0d-Sup3r", "sk-live-9f8a7b6c5d", "AKIAABCDEFGHIJKLMNOP", "abcdefgh12345678", "hunter22"] {
            assert!(!out.contains(secret), "{secret} leaked:\n{out}");
        }
        assert_eq!(n, 5, "{out}");
    }

    #[test]
    fn masks_pem_blocks_and_provider_tokens() {
        let pem = "a\n-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXk\n-----END OPENSSH PRIVATE KEY-----\nz";
        let (out, n) = mask(pem);
        assert_eq!((out.as_str(), n), ("a\n••••••••\nz", 1));
        let (out, _) = mask("ghp_abcdefghijklmnopqrstuvwxyz0123 and xoxb-1234567890-abc");
        assert!(!out.contains("ghp_") && !out.contains("xoxb-"));
    }

    #[test]
    fn masks_quoted_values_options_and_tokens_without_a_name() {
        let input = concat!(
            "DB_PASSWORD=\"correct horse battery\"\n",
            "{\"password\": \"hunter2\", \"client_secret\":\"abc123def\"}\n",
            "redis://:s3cretpw@10.0.0.5:6379/0\n",
            "mysql -uroot -pS3cret! shop\n",
            "mysqldump --password hunter3 shop\n",
            "X-Api-Key: 9f8a7b6c5d4e\n",
            "Authorization: Token 0123456789abcdef\n",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dBjftJeZ4CVPmB92K27uhbUJU1p1r_wW1gFWFOEjXk\n",
            // Made-up tokens, written in pieces so no scanner takes this file for a leak.
            "sk_", "live_", "Zz9Yy8Xx7Ww6Vv5Uu4Tt3Ss2 ", "github_", "pat_", "11ABCDEFG0abcdefghijkl_mnop ", "gl", "pat-", "abcdefghij0123456789\n",
        );
        let (out, _) = mask(input);
        for secret in ["correct", "horse", "battery", "hunter2", "abc123def", "s3cretpw", "S3cret!", "hunter3", "9f8a7b6c5d4e", "0123456789abcdef", "eyJhbGci", "Zz9Yy8Xx7W", "11ABCDEFG0", "abcdefghij0123456789"] {
            assert!(!out.contains(secret), "{secret} leaked:\n{out}");
        }
        assert!(out.contains("10.0.0.5:6379") && out.contains("shop"), "what is not secret stays:\n{out}");
        let cut = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXk\nAAAAB3NzaC1";
        assert_eq!(mask(cut).0, MASK, "a key cut short by a line limit");
    }

    #[test]
    fn leaves_ordinary_output_alone() {
        let text = "total 48K\n-rw-r----- 1 www-data adm 28K access.log\nload average: 0.24\n토큰 없음";
        assert_eq!(mask(text), (text.to_string(), 0));
    }
}
