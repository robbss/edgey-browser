use std::ffi::CStr;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::slice;
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;
use windows::Win32::Security::Cryptography::UI::CryptUIDlgViewContext;
use windows::Win32::Security::Cryptography::{
    szOID_COMMON_NAME, szOID_ORGANIZATION_NAME, szOID_SUBJECT_ALT_NAME2,
    CertAddEncodedCertificateToStore, CertCloseStore, CertCreateCertificateContext,
    CertFindExtension, CertFreeCertificateContext, CertGetNameStringW, CertGetPublicKeyLength,
    CertOpenStore, CryptDecodeObjectEx, CryptHashCertificate2, BCRYPT_SHA256_ALGORITHM,
    CERT_ALT_NAME_INFO, CERT_CONTEXT, CERT_EXTENSION, CERT_NAME_ATTR_TYPE, CERT_NAME_ISSUER_FLAG,
    CERT_NAME_SIMPLE_DISPLAY_TYPE, CERT_OPEN_STORE_FLAGS, CERT_QUERY_ENCODING_TYPE,
    CERT_STORE_ADD_ALWAYS, CERT_STORE_CERTIFICATE_CONTEXT, CERT_STORE_PROV_MEMORY, HCERTSTORE,
    PKCS_7_ASN_ENCODING, X509_ALTERNATE_NAME, X509_ASN_ENCODING,
};
use windows_core::HSTRING;

// wincrypt.h values (not all exported as constants in windows 0.62)
const CERT_ALT_NAME_DNS_NAME: u32 = 3;
const CERT_ALT_NAME_IP_ADDRESS: u32 = 8;

/// Windows FILETIME epoch (1601-01-01) to Unix epoch (1970-01-01) in 100ns ticks.
const FILETIME_UNIX_EPOCH_TICKS: i128 = 116_444_736_000_000_000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CertificateInfo {
    pub origin: String,
    pub subject_cn: String,
    pub subject_org: String,
    pub issuer_cn: String,
    pub issuer_org: String,
    pub valid_from: String,
    pub valid_to: String,
    pub days_remaining: Option<i64>,
    pub serial_hex: String,
    pub signature_alg: String,
    pub public_key: String,
    pub sha256_fingerprint: String,
    pub san_dns: Vec<String>,
    pub chain_subjects: Vec<String>,
    pub tls_protocol: String,
    pub tls_cipher: String,
    pub tls_key_exchange: String,
    pub chain_der: Vec<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SiteCertStatus {
    NotApplicable,
    Loading,
    Loaded(Box<CertificateInfo>),
    Unavailable(String),
}

struct CertContextGuard(*const CERT_CONTEXT);

impl Drop for CertContextGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = CertFreeCertificateContext(Some(self.0));
            }
        }
    }
}

struct CertStoreGuard(HCERTSTORE);

impl Drop for CertStoreGuard {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                let _ = CertCloseStore(Some(self.0), 0);
            }
        }
    }
}

pub fn extract_https_origin(url_str: &str) -> Option<String> {
    let parsed = Url::parse(url_str).ok()?;
    if !parsed.scheme().eq_ignore_ascii_case("https") {
        return None;
    }
    let host = parsed.host_str()?;
    match parsed.port() {
        Some(port) => Some(format!("https://{host}:{port}")),
        None => Some(format!("https://{host}")),
    }
}

pub fn format_colon_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            out.push(':');
        }
        use std::fmt::Write;
        let _ = write!(out, "{b:02X}");
    }
    out
}

pub fn format_pem_chain(chain_der: &[Vec<u8>]) -> String {
    let mut out = String::new();
    for (idx, der) in chain_der.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let b64 = crate::webview::encode_base64(der);
        out.push_str("-----BEGIN CERTIFICATE-----\n");
        let bytes = b64.as_bytes();
        for chunk in bytes.chunks(64) {
            if let Ok(line) = std::str::from_utf8(chunk) {
                out.push_str(line);
                out.push('\n');
            }
        }
        out.push_str("-----END CERTIFICATE-----\n");
    }
    out
}

pub fn friendly_oid_name(oid: &str) -> String {
    match oid.trim() {
        "1.2.840.113549.1.1.11" => "RSA SHA-256".to_string(),
        "1.2.840.113549.1.1.12" => "RSA SHA-384".to_string(),
        "1.2.840.113549.1.1.13" => "RSA SHA-512".to_string(),
        "1.2.840.113549.1.1.5" => "RSA SHA-1".to_string(),
        "1.2.840.113549.1.1.10" => "RSA-PSS".to_string(),
        "1.2.840.10045.4.3.2" => "ECDSA SHA-256".to_string(),
        "1.2.840.10045.4.3.3" => "ECDSA SHA-384".to_string(),
        "1.2.840.10045.4.3.4" => "ECDSA SHA-512".to_string(),
        "1.3.101.112" => "Ed25519".to_string(),
        "1.3.101.113" => "Ed448".to_string(),
        "1.2.840.113549.1.1.1" => "RSA".to_string(),
        "1.2.840.10045.2.1" => "ECDSA".to_string(),
        other => other.to_string(),
    }
}

/// Howard Hinnant's `civil_from_days` algorithm: days since 1970-01-01 -> (Y, M, D).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if m <= 2 { y + 1 } else { y };
    (year, m, d)
}

pub fn filetime_to_ymd_and_unix(low: u32, high: u32) -> (String, i64) {
    let ticks = (((high as u64) << 32) | (low as u64)) as i128;
    let unix_secs = ((ticks - FILETIME_UNIX_EPOCH_TICKS) / 10_000_000) as i64;
    let days = unix_secs.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    (format!("{year:04}-{month:02}-{day:02}"), unix_secs)
}

unsafe fn get_cert_name_attr(
    ctx: *const CERT_CONTEXT,
    dw_type: u32,
    dw_flags: u32,
    oid: Option<windows_core::PCSTR>,
) -> String {
    let param = oid.map(|o| o.as_ptr() as *const core::ffi::c_void);
    let needed = CertGetNameStringW(ctx, dw_type, dw_flags, param, None);
    if needed <= 1 {
        return String::new();
    }
    let mut buf = vec![0u16; needed as usize];
    let written = CertGetNameStringW(ctx, dw_type, dw_flags, param, Some(&mut buf));
    if written <= 1 {
        return String::new();
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

unsafe fn extract_sans(extensions: &[CERT_EXTENSION]) -> Vec<String> {
    let ext_ptr = CertFindExtension(szOID_SUBJECT_ALT_NAME2, extensions);
    if ext_ptr.is_null() {
        return Vec::new();
    }
    let ext = &*ext_ptr;
    if ext.Value.pbData.is_null() || ext.Value.cbData == 0 {
        return Vec::new();
    }
    let ext_bytes = slice::from_raw_parts(ext.Value.pbData, ext.Value.cbData as usize);
    let mut cb = 0u32;
    if CryptDecodeObjectEx(
        X509_ASN_ENCODING,
        X509_ALTERNATE_NAME,
        ext_bytes,
        0,
        None,
        None,
        &mut cb,
    )
    .is_err()
        || cb == 0
    {
        return Vec::new();
    }
    let mut buf = vec![0u8; cb as usize];
    if CryptDecodeObjectEx(
        X509_ASN_ENCODING,
        X509_ALTERNATE_NAME,
        ext_bytes,
        0,
        None,
        Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
        &mut cb,
    )
    .is_err()
    {
        return Vec::new();
    }
    let alt_info = &*(buf.as_ptr() as *const CERT_ALT_NAME_INFO);
    if alt_info.rgAltEntry.is_null() || alt_info.cAltEntry == 0 {
        return Vec::new();
    }
    let entries = slice::from_raw_parts(alt_info.rgAltEntry, alt_info.cAltEntry as usize);
    let mut out = Vec::new();
    for entry in entries {
        if entry.dwAltNameChoice == CERT_ALT_NAME_DNS_NAME {
            let pw = entry.Anonymous.pwszDNSName;
            if !pw.is_null() {
                if let Ok(s) = pw.to_string() {
                    let s = s.trim();
                    if !s.is_empty() && !out.iter().any(|x: &String| x == s) {
                        out.push(s.to_string());
                    }
                }
            }
        } else if entry.dwAltNameChoice == CERT_ALT_NAME_IP_ADDRESS {
            let blob = entry.Anonymous.IPAddress;
            if !blob.pbData.is_null() {
                let ip_bytes = slice::from_raw_parts(blob.pbData, blob.cbData as usize);
                let formatted = if ip_bytes.len() == 4 {
                    Some(Ipv4Addr::new(ip_bytes[0], ip_bytes[1], ip_bytes[2], ip_bytes[3]).to_string())
                } else if ip_bytes.len() == 16 {
                    let mut octets = [0u8; 16];
                    octets.copy_from_slice(ip_bytes);
                    Some(Ipv6Addr::from(octets).to_string())
                } else {
                    None
                };
                if let Some(ip_s) = formatted {
                    if !out.iter().any(|x: &String| x == &ip_s) {
                        out.push(ip_s);
                    }
                }
            }
        }
    }
    out
}

pub fn parse_der_certificate_chain(origin: &str, chain_der: &[Vec<u8>]) -> Option<CertificateInfo> {
    let leaf_der = chain_der.first()?;
    if leaf_der.is_empty() {
        return None;
    }
    let encoding = X509_ASN_ENCODING | PKCS_7_ASN_ENCODING;
    unsafe {
        let leaf_raw = CertCreateCertificateContext(encoding, leaf_der);
        if leaf_raw.is_null() {
            return None;
        }
        let _leaf_guard = CertContextGuard(leaf_raw);
        let cert_ctx = &*leaf_raw;
        if cert_ctx.pCertInfo.is_null() {
            return None;
        }
        let info = &*cert_ctx.pCertInfo;

        let mut subject_cn = get_cert_name_attr(leaf_raw, CERT_NAME_ATTR_TYPE, 0, Some(szOID_COMMON_NAME));
        if subject_cn.is_empty() {
            subject_cn = get_cert_name_attr(leaf_raw, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None);
        }
        let subject_org = get_cert_name_attr(leaf_raw, CERT_NAME_ATTR_TYPE, 0, Some(szOID_ORGANIZATION_NAME));

        let mut issuer_cn = get_cert_name_attr(
            leaf_raw,
            CERT_NAME_ATTR_TYPE,
            CERT_NAME_ISSUER_FLAG,
            Some(szOID_COMMON_NAME),
        );
        if issuer_cn.is_empty() {
            issuer_cn = get_cert_name_attr(
                leaf_raw,
                CERT_NAME_SIMPLE_DISPLAY_TYPE,
                CERT_NAME_ISSUER_FLAG,
                None,
            );
        }
        let issuer_org = get_cert_name_attr(
            leaf_raw,
            CERT_NAME_ATTR_TYPE,
            CERT_NAME_ISSUER_FLAG,
            Some(szOID_ORGANIZATION_NAME),
        );

        // Windows stores CERT_INFO.SerialNumber in little-endian byte order; reverse for display.
        let serial_hex = if !info.SerialNumber.pbData.is_null() && info.SerialNumber.cbData > 0 {
            let mut serial_bytes =
                slice::from_raw_parts(info.SerialNumber.pbData, info.SerialNumber.cbData as usize)
                    .to_vec();
            serial_bytes.reverse();
            format_colon_hex(&serial_bytes)
        } else {
            String::new()
        };

        let signature_alg = if !info.SignatureAlgorithm.pszObjId.is_null() {
            let oid = CStr::from_ptr(info.SignatureAlgorithm.pszObjId.0 as *const i8)
                .to_string_lossy();
            friendly_oid_name(&oid)
        } else {
            String::new()
        };

        let pk_alg = if !info.SubjectPublicKeyInfo.Algorithm.pszObjId.is_null() {
            let oid = CStr::from_ptr(info.SubjectPublicKeyInfo.Algorithm.pszObjId.0 as *const i8)
                .to_string_lossy();
            friendly_oid_name(&oid)
        } else {
            String::new()
        };
        let pk_bits = CertGetPublicKeyLength(encoding, &info.SubjectPublicKeyInfo);
        let public_key = match (pk_alg.is_empty(), pk_bits) {
            (false, b) if b > 0 => format!("{pk_alg} {b}-bit"),
            (false, _) => pk_alg,
            (true, b) if b > 0 => format!("{b}-bit"),
            _ => String::new(),
        };

        let (valid_from, _) = filetime_to_ymd_and_unix(info.NotBefore.dwLowDateTime, info.NotBefore.dwHighDateTime);
        let (valid_to, not_after_unix) =
            filetime_to_ymd_and_unix(info.NotAfter.dwLowDateTime, info.NotAfter.dwHighDateTime);
        let days_remaining = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|d| (not_after_unix - d.as_secs() as i64).div_euclid(86_400));

        let mut sha256_buf = [0u8; 32];
        let mut sha256_len = sha256_buf.len() as u32;
        let sha256_fingerprint = if CryptHashCertificate2(
            BCRYPT_SHA256_ALGORITHM,
            0,
            None,
            Some(leaf_der),
            Some(sha256_buf.as_mut_ptr()),
            &mut sha256_len,
        )
        .is_ok()
        {
            format_colon_hex(&sha256_buf[..sha256_len as usize])
        } else {
            String::new()
        };

        let san_dns = if !info.rgExtension.is_null() && info.cExtension > 0 {
            let exts = slice::from_raw_parts(info.rgExtension, info.cExtension as usize);
            extract_sans(exts)
        } else {
            Vec::new()
        };

        let mut chain_subjects = Vec::new();
        for der in chain_der {
            if der.is_empty() {
                continue;
            }
            let c_raw = CertCreateCertificateContext(encoding, der);
            if c_raw.is_null() {
                continue;
            }
            let _g = CertContextGuard(c_raw);
            let mut label = get_cert_name_attr(c_raw, CERT_NAME_ATTR_TYPE, 0, Some(szOID_COMMON_NAME));
            if label.is_empty() {
                label = get_cert_name_attr(c_raw, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None);
            }
            if !label.is_empty() {
                chain_subjects.push(label);
            }
        }

        Some(CertificateInfo {
            origin: origin.to_string(),
            subject_cn,
            subject_org,
            issuer_cn,
            issuer_org,
            valid_from,
            valid_to,
            days_remaining,
            serial_hex,
            signature_alg,
            public_key,
            sha256_fingerprint,
            san_dns,
            chain_subjects,
            tls_protocol: String::new(),
            tls_cipher: String::new(),
            tls_key_exchange: String::new(),
            chain_der: chain_der.to_vec(),
        })
    }
}

pub fn open_windows_cert_dialog(title: String, chain_der: Vec<Vec<u8>>) {
    if chain_der.is_empty() {
        return;
    }
    std::thread::spawn(move || unsafe {
        let encoding = X509_ASN_ENCODING | PKCS_7_ASN_ENCODING;
        let Ok(store) = CertOpenStore(
            CERT_STORE_PROV_MEMORY,
            CERT_QUERY_ENCODING_TYPE(0),
            None,
            CERT_OPEN_STORE_FLAGS(0),
            None,
        ) else {
            crate::webview::log_webview_error("CertOpenStore(MEMORY) failed for cert dialog");
            return;
        };
        let _store_guard = CertStoreGuard(store);

        let mut leaf_ctx: *mut CERT_CONTEXT = std::ptr::null_mut();
        for (i, der) in chain_der.iter().enumerate() {
            if der.is_empty() {
                continue;
            }
            if i == 0 {
                let _ = CertAddEncodedCertificateToStore(
                    Some(store),
                    encoding,
                    der,
                    CERT_STORE_ADD_ALWAYS,
                    Some(&mut leaf_ctx),
                );
            } else {
                let _ = CertAddEncodedCertificateToStore(
                    Some(store),
                    encoding,
                    der,
                    CERT_STORE_ADD_ALWAYS,
                    None,
                );
            }
        }
        if leaf_ctx.is_null() {
            return;
        }
        let _leaf_guard = CertContextGuard(leaf_ctx);
        let title_h = HSTRING::from(if title.is_empty() {
            "Certificate"
        } else {
            title.as_str()
        });
        let _ = CryptUIDlgViewContext(
            CERT_STORE_CERTIFICATE_CONTEXT,
            leaf_ctx as *const core::ffi::c_void,
            None,
            &title_h,
            0,
            std::ptr::null(),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_https_origin_handles_default_and_custom_ports() {
        assert_eq!(
            extract_https_origin("https://example.com/path?q=1#hash"),
            Some("https://example.com".to_string())
        );
        assert_eq!(
            extract_https_origin("https://example.com:8443/api"),
            Some("https://example.com:8443".to_string())
        );
        assert_eq!(
            extract_https_origin("https://example.com:443/"),
            Some("https://example.com".to_string())
        );
        assert_eq!(extract_https_origin("http://example.com/"), None);
        assert_eq!(extract_https_origin("edgey://settings"), None);
        assert_eq!(extract_https_origin("not a url"), None);
    }

    #[test]
    fn filetime_to_ymd_and_unix_converts_known_dates() {
        // 1970-01-01 00:00:00 UTC
        let epoch = FILETIME_UNIX_EPOCH_TICKS as u64;
        let (ymd, unix) = filetime_to_ymd_and_unix(epoch as u32, (epoch >> 32) as u32);
        assert_eq!(ymd, "1970-01-01");
        assert_eq!(unix, 0);

        // 2024-02-29 00:00:00 UTC (leap day): unix = 1709164800
        let leap = (FILETIME_UNIX_EPOCH_TICKS + 1_709_164_800i128 * 10_000_000) as u64;
        let (ymd2, unix2) = filetime_to_ymd_and_unix(leap as u32, (leap >> 32) as u32);
        assert_eq!(ymd2, "2024-02-29");
        assert_eq!(unix2, 1_709_164_800);

        // 2026-12-22 00:00:00 UTC: unix = 1797897600
        let d2026 = (FILETIME_UNIX_EPOCH_TICKS + 1_797_897_600i128 * 10_000_000) as u64;
        let (ymd3, unix3) = filetime_to_ymd_and_unix(d2026 as u32, (d2026 >> 32) as u32);
        assert_eq!(ymd3, "2026-12-22");
        assert_eq!(unix3, 1_797_897_600);
    }

    #[test]
    fn format_colon_hex_and_pem_chain_produce_valid_pem() {
        assert_eq!(format_colon_hex(&[0x0A, 0xBC, 0x01]), "0A:BC:01");
        assert_eq!(format_colon_hex(&[]), "");

        let fake_cert_a = vec![0x30u8; 60]; // 80 base64 chars -> wraps to 64 + 16
        let fake_cert_b = vec![0xAAu8; 3];
        let pem = format_pem_chain(&[fake_cert_a, fake_cert_b]);
        let begins = pem.matches("-----BEGIN CERTIFICATE-----\n").count();
        let ends = pem.matches("-----END CERTIFICATE-----\n").count();
        assert_eq!(begins, 2);
        assert_eq!(ends, 2);
        for line in pem.lines() {
            if !line.starts_with("-----") {
                assert!(line.len() <= 64, "base64 line too long: {}", line.len());
            }
        }
    }

    #[test]
    fn friendly_oid_name_maps_common_algorithms() {
        assert_eq!(friendly_oid_name("1.2.840.113549.1.1.11"), "RSA SHA-256");
        assert_eq!(friendly_oid_name("1.2.840.10045.4.3.2"), "ECDSA SHA-256");
        assert_eq!(friendly_oid_name("1.3.101.112"), "Ed25519");
        assert_eq!(friendly_oid_name("1.2.3.4.5"), "1.2.3.4.5");
    }

    #[test]
    fn parse_der_certificate_chain_rejects_invalid_bytes_safely() {
        assert!(parse_der_certificate_chain("https://example.com", &[]).is_none());
        assert!(parse_der_certificate_chain("https://example.com", &[vec![]]).is_none());
        assert!(
            parse_der_certificate_chain("https://example.com", &[vec![0xDE, 0xAD, 0xBE, 0xEF]])
                .is_none()
        );
    }
}
