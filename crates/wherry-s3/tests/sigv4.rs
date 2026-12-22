use wherry_s3::sigv4::{self, EMPTY_SHA256, Request};

const S3_ACCESS_KEY: &str = "AKIAIOSFODNN7EXAMPLE";
const S3_SECRET: &str = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
const S3_DATE: &str = "20130524T000000Z";
const S3_HOST: &str = "examplebucket.s3.amazonaws.com";

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

fn s3_sign(
    method: &str,
    uri: &str,
    query: &[(&str, &str)],
    headers: &[(&str, &str)],
    payload: &str,
) -> sigv4::Signature {
    let query = pairs(query);
    let headers = pairs(headers);
    let req = Request { method, canonical_uri: uri, query: &query, headers: &headers, payload_hash: payload };
    sigv4::sign(&req, S3_ACCESS_KEY, S3_SECRET, S3_DATE, "us-east-1", "s3")
}

#[test]
fn aws_s3_example_get_object_with_range() {
    let sig = s3_sign(
        "GET",
        "/test.txt",
        &[],
        &[("Host", S3_HOST), ("Range", "bytes=0-9"), ("x-amz-content-sha256", EMPTY_SHA256), ("x-amz-date", S3_DATE)],
        EMPTY_SHA256,
    );
    assert_eq!(
        sig.canonical_request,
        format!(
            "GET\n/test.txt\n\nhost:{S3_HOST}\nrange:bytes=0-9\nx-amz-content-sha256:{EMPTY_SHA256}\nx-amz-date:{S3_DATE}\n\nhost;range;x-amz-content-sha256;x-amz-date\n{EMPTY_SHA256}"
        )
    );
    assert_eq!(
        sig.string_to_sign,
        "AWS4-HMAC-SHA256\n20130524T000000Z\n20130524/us-east-1/s3/aws4_request\n7344ae5b7ee6c3e7e6b0fe0640412a37625d1fbfff95c48bbb2dc43964946972"
    );
    assert_eq!(sig.signature, "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41");
    assert_eq!(
        sig.authorization,
        "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, SignedHeaders=host;range;x-amz-content-sha256;x-amz-date, Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
    );
}

#[test]
fn aws_s3_example_put_object() {
    let payload = sigv4::sha256_hex(b"Welcome to Amazon S3.");
    assert_eq!(payload, "44ce7dd67c959e0d3524ffac1771dfbba87d2b6b4b4e99e42034a8b803f8b072");
    let uri = format!("/{}", sigv4::uri_encode("test$file.text", false));
    assert_eq!(uri, "/test%24file.text");
    let sig = s3_sign(
        "PUT",
        &uri,
        &[],
        &[
            ("Date", "Fri, 24 May 2013 00:00:00 GMT"),
            ("Host", S3_HOST),
            ("x-amz-date", S3_DATE),
            ("x-amz-storage-class", "REDUCED_REDUNDANCY"),
            ("x-amz-content-sha256", &payload),
        ],
        &payload,
    );
    assert_eq!(sig.signed_headers, "date;host;x-amz-content-sha256;x-amz-date;x-amz-storage-class");
    assert_eq!(sig.signature, "98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd");
}

#[test]
fn aws_s3_example_get_bucket_lifecycle() {
    let sig = s3_sign(
        "GET",
        "/",
        &[("lifecycle", "")],
        &[("Host", S3_HOST), ("x-amz-date", S3_DATE), ("x-amz-content-sha256", EMPTY_SHA256)],
        EMPTY_SHA256,
    );
    assert!(sig.canonical_request.starts_with("GET\n/\nlifecycle=\n"));
    assert_eq!(sig.signature, "fea454ca298b7da1c68078a5d1bdbfbbe0d65c699e0f91ac7a200a0136783543");
}

#[test]
fn aws_s3_example_list_objects() {
    let sig = s3_sign(
        "GET",
        "/",
        &[("prefix", "J"), ("max-keys", "2")],
        &[("Host", S3_HOST), ("x-amz-date", S3_DATE), ("x-amz-content-sha256", EMPTY_SHA256)],
        EMPTY_SHA256,
    );
    assert!(sig.canonical_request.starts_with("GET\n/\nmax-keys=2&prefix=J\n"));
    assert_eq!(sig.signature, "34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7");
}

#[test]
fn aws_general_example_iam_list_users() {
    let query = pairs(&[("Action", "ListUsers"), ("Version", "2010-05-08")]);
    let headers = pairs(&[
        ("Content-Type", "application/x-www-form-urlencoded; charset=utf-8"),
        ("Host", "iam.amazonaws.com"),
        ("X-Amz-Date", "20150830T123600Z"),
    ]);
    let req =
        Request { method: "GET", canonical_uri: "/", query: &query, headers: &headers, payload_hash: EMPTY_SHA256 };
    let sig = sigv4::sign(
        &req,
        "AKIDEXAMPLE",
        "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
        "20150830T123600Z",
        "us-east-1",
        "iam",
    );
    assert_eq!(
        sigv4::sha256_hex(sig.canonical_request.as_bytes()),
        "f536975d06c0309214f805bb90ccff089219ecd68b2577efef23edd43b7e1a59"
    );
    assert_eq!(sig.signature, "5d672d79c15b13162d9279b0855cfba6789a8edb4c82c400e06b5924a6f2b5d7");
}

#[test]
fn aws_signing_key_examples() {
    let secret = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";
    assert_eq!(
        hex(&sigv4::signing_key(secret, "20150830", "us-east-1", "iam")),
        "c4afb1cc5771d871763a393e44b703571b55cc28424d1a5e86da6ed3c154a4b9"
    );
    assert_eq!(
        hex(&sigv4::signing_key(secret, "20120215", "us-east-1", "iam")),
        "f4780e2d9f65fa895f9c67b32ce1baf0b0d8a43505a000a1a9e090d414db404d"
    );
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[test]
fn uri_and_query_encoding() {
    assert_eq!(sigv4::uri_encode("a b+c/~d_e-f.g", false), "a%20b%2Bc/~d_e-f.g");
    assert_eq!(sigv4::uri_encode("a b+c/~d", true), "a%20b%2Bc%2F~d");
    assert_eq!(sigv4::uri_encode("100%#?&=*", false), "100%25%23%3F%26%3D%2A");
    assert_eq!(sigv4::uri_encode("ключ ü", false), "%D0%BA%D0%BB%D1%8E%D1%87%20%C3%BC");
    let q = pairs(&[("prefix", "a b/"), ("delimiter", "/"), ("list-type", "2"), ("continuation-token", "1+x=")]);
    assert_eq!(sigv4::canonical_query(&q), "continuation-token=1%2Bx%3D&delimiter=%2F&list-type=2&prefix=a%20b%2F");
    let q = pairs(&[("uploads", ""), ("prefix", "k")]);
    assert_eq!(sigv4::canonical_query(&q), "prefix=k&uploads=");
}

#[test]
fn canonical_headers_trim_and_merge() {
    let headers = pairs(&[("X-Amz-Meta-A", "  two   spaces  "), ("host", "h"), ("x-amz-meta-a", "second")]);
    let (canonical, signed) = sigv4::canonical_headers(&headers);
    assert_eq!(canonical, "host:h\nx-amz-meta-a:two spaces,second\n");
    assert_eq!(signed, "host;x-amz-meta-a");
}
