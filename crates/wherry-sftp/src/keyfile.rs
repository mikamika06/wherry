use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use russh::keys::PrivateKey;

const EC_PUBLIC_KEY_OID: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];

pub fn decode(text: &str, passphrase: Option<&str>) -> Result<PrivateKey, russh::keys::Error> {
    let err = match russh::keys::decode_secret_key(text, passphrase) {
        Ok(k) => return Ok(k),
        Err(e) => e,
    };
    if let Some(sec1) = pem_body(text, "PRIVATE KEY").and_then(|der| explicit_ec_pkcs8_to_sec1(&der)) {
        let pem = format!("-----BEGIN EC PRIVATE KEY-----\n{}\n-----END EC PRIVATE KEY-----\n", STANDARD.encode(sec1));
        if let Ok(k) = russh::keys::decode_secret_key(&pem, None) {
            return Ok(k);
        }
    }
    Err(err)
}

fn pem_body(text: &str, label: &str) -> Option<Vec<u8>> {
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let start = text.find(&begin)? + begin.len();
    let stop = start + text[start..].find(&end)?;
    let b64: String = text[start..stop].chars().filter(|c| !c.is_whitespace()).collect();
    STANDARD.decode(b64).ok()
}

struct Tlv<'a> {
    tag: u8,
    whole: &'a [u8],
    content: &'a [u8],
}

fn tlv(input: &[u8]) -> Option<(Tlv<'_>, &[u8])> {
    let tag = *input.first()?;
    let first = *input.get(1)? as usize;
    let (len, header) = if first < 0x80 {
        (first, 2)
    } else {
        let n = first & 0x7f;
        if n == 0 || n > 4 {
            return None;
        }
        let mut len = 0usize;
        for i in 0..n {
            len = (len << 8) | *input.get(2 + i)? as usize;
        }
        (len, 2 + n)
    };
    let end = header.checked_add(len)?;
    if end > input.len() {
        return None;
    }
    Some((Tlv { tag, whole: &input[..end], content: &input[header..end] }, &input[end..]))
}

fn der(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let len = content.len();
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes: Vec<u8> = len.to_be_bytes().into_iter().skip_while(|b| *b == 0).collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend(bytes);
    }
    out.extend_from_slice(content);
    out
}

fn explicit_ec_pkcs8_to_sec1(pkcs8: &[u8]) -> Option<Vec<u8>> {
    let (outer, _) = tlv(pkcs8)?;
    if outer.tag != 0x30 {
        return None;
    }
    let (version, rest) = tlv(outer.content)?;
    let (algorithm, rest) = tlv(rest)?;
    let (private, _) = tlv(rest)?;
    if version.tag != 0x02 || algorithm.tag != 0x30 || private.tag != 0x04 {
        return None;
    }
    let (oid, rest) = tlv(algorithm.content)?;
    let (params, _) = tlv(rest)?;
    if oid.tag != 0x06 || oid.content != EC_PUBLIC_KEY_OID || params.tag != 0x30 {
        return None;
    }
    let (sec1, _) = tlv(private.content)?;
    if sec1.tag != 0x30 {
        return None;
    }
    let (ec_version, rest) = tlv(sec1.content)?;
    let (key, mut rest) = tlv(rest)?;
    if ec_version.tag != 0x02 || key.tag != 0x04 {
        return None;
    }
    let mut body = Vec::new();
    body.extend_from_slice(ec_version.whole);
    body.extend_from_slice(key.whole);
    body.extend(der(0xa0, params.whole));
    while !rest.is_empty() {
        let (field, next) = tlv(rest)?;
        if field.tag == 0xa0 {
            return None;
        }
        body.extend_from_slice(field.whole);
        rest = next;
    }
    Some(der(0x30, &body))
}

#[cfg(test)]
mod tests {
    use super::*;

    const P256: &str = "-----BEGIN PRIVATE KEY-----
MIIBeQIBADCCAQMGByqGSM49AgEwgfcCAQEwLAYHKoZIzj0BAQIhAP////8AAAAB
AAAAAAAAAAAAAAAA////////////////MFsEIP////8AAAABAAAAAAAAAAAAAAAA
///////////////8BCBaxjXYqjqT57PrvVV2mIa8ZR0GsMxTsPY7zjw+J9JgSwMV
AMSdNgiG5wSTamZ44ROdJreBn36QBEEEaxfR8uEsQkf4vOblY6RA8ncDfYEt6zOg
9KE5RdiYwpZP40Li/hp/m47n60p8D54WK84zV2sxXs7LtkBoN79R9QIhAP////8A
AAAA//////////+85vqtpxeehPO5ysL8YyVRAgEBBG0wawIBAQQggQafVR5StIfP
I7Uj8KY6v7IGROSoUtN+nRHDHVkS8EihRANCAAS6U5Tw0u+HszafieBvdkTKuBWd
rL1jERizYV3NtIkX2UwUpAVmqIX3u5k5/8OOPLazcEhJdhVhDOCvayCymtiA
-----END PRIVATE KEY-----
";
    const P256_PUBLIC: &str = "AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBLpTlPDS74ezNp+J4G92RMq4FZ2svWMRGLNhXc20iRfZTBSkBWaohfe7mTn/w448trNwSEl2FWEM4K9rILKa2IA=";

    const P384: &str = "-----BEGIN PRIVATE KEY-----
MIICDAIBADCCAWQGByqGSM49AgEwggFXAgEBMDwGByqGSM49AQECMQD/////////
/////////////////////////////////v////8AAAAAAAAAAP////8wewQw////
//////////////////////////////////////7/////AAAAAAAAAAD////8BDCz
MS+n4j7n5JiOBWvj+C0ZGB2cbv6BQRIDFAiPUBOHWsZWOY2KLtGdKoXI7dPsKu8D
FQCjNZJqoxmieh0AiWpnc6SCes2scwRhBKqHyiK+iwU3jrHHHvMgrXRuHTtii6eb
mFn3QeCCVCo4VQLyXb9VKWw6VF44cnYKtzYX3kqWJixvXZ6Yv5KS3Cn49B29KJoU
fOnaMRO18LjACmCxzh1+gZ16Qx18kOoOXwIxAP//////////////////////////
/////8djTYH0Ny3fWBoNskiwp3rs7BlqzMUpcwIBAQSBnjCBmwIBAQQwR3mnicDL
e6H6o8xjxzxH1gGrJ4OXYjeTnM0UAwnbugb9IgCfL62DMWOgpPcHCOoToWQDYgAE
L407x86QzsiPThltXdb8rwrTa4Um+1OGITJUxMnMjtGop/EmmJgwCHxqN+UPuXAZ
DNgUK9M7liDXv3WaOo7QVxhkQCy8pD7gv1k85S+0HjVgTOoXqc78GinSLflGnXJX
-----END PRIVATE KEY-----
";
    const P384_PUBLIC: &str = "AAAAE2VjZHNhLXNoYTItbmlzdHAzODQAAAAIbmlzdHAzODQAAABhBC+NO8fOkM7Ij04ZbV3W/K8K02uFJvtThiEyVMTJzI7RqKfxJpiYMAh8ajflD7lwGQzYFCvTO5Yg1791mjqO0FcYZEAsvKQ+4L9ZPOUvtB41YEzqF6nO/Bop0i35Rp1yVw==";

    #[test]
    fn pkcs8_with_explicit_curve_parameters_from_libressl() {
        for (pem, public) in [(P256, P256_PUBLIC), (P384, P384_PUBLIC)] {
            assert!(russh::keys::decode_secret_key(pem, None).is_err());
            let key = decode(pem, None).unwrap();
            assert_eq!(STANDARD.encode(key.public_key().to_bytes().unwrap()), public);
        }
    }

    #[test]
    fn der_lengths_round_trip() {
        for len in [0usize, 1, 127, 128, 255, 256, 70000] {
            let content = vec![7u8; len];
            let encoded = der(0x04, &content);
            let (t, rest) = tlv(&encoded).unwrap();
            assert!(rest.is_empty());
            assert_eq!((t.tag, t.content.len()), (0x04, len));
        }
        assert!(tlv(&[0x30, 0x85, 1, 1, 1, 1, 1]).is_none());
        assert!(tlv(&[0x30, 0x05, 1]).is_none());
        assert!(explicit_ec_pkcs8_to_sec1(b"not der").is_none());
    }
}
