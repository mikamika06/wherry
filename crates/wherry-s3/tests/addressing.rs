use wherry_core::{HashKind, S3UrlStyle};
use wherry_s3::endpoint::{Endpoint, Provider, dns_compatible, region_from_endpoint_host};
use wherry_s3::{HeadInfo, MAX_PARTS, MIB, checksum_from_head, part_size_for, time, xml};

fn q(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

#[test]
fn minio_url_is_path_style() {
    let ep = Endpoint::parse("http://127.0.0.1:9000", 0, false).unwrap();
    assert!(!ep.https);
    assert_eq!(ep.port, Some(9000));
    assert_eq!(ep.provider, Provider::Generic);
    let t = ep.target(S3UrlStyle::Auto, "us-east-1", Some("bucket"), Some("dir/a b+c.txt"), &[]);
    assert_eq!(t.url, "http://127.0.0.1:9000/bucket/dir/a%20b%2Bc.txt");
    assert_eq!(t.host, "127.0.0.1:9000");
    assert_eq!(t.canonical_uri, "/bucket/dir/a%20b%2Bc.txt");
    assert!(!t.virtual_host);
    let t = ep.target(S3UrlStyle::VirtualHost, "us-east-1", Some("bucket"), None, &q(&[("list-type", "2")]));
    assert_eq!(t.url, "http://127.0.0.1:9000/bucket?list-type=2");
}

#[test]
fn aws_default_is_virtual_host_with_regional_endpoint() {
    let ep = Endpoint::parse("", 0, false).unwrap();
    assert!(ep.https && ep.is_aws());
    assert_eq!(ep.host, "s3.amazonaws.com");
    assert_eq!(ep.region_for_site(""), "us-east-1");
    let t = ep.target(S3UrlStyle::Auto, "eu-west-1", Some("my-bucket"), Some("photos/2024/a b.jpg"), &[]);
    assert_eq!(t.url, "https://my-bucket.s3.eu-west-1.amazonaws.com/photos/2024/a%20b.jpg");
    assert_eq!(t.host, "my-bucket.s3.eu-west-1.amazonaws.com");
    assert_eq!(t.canonical_uri, "/photos/2024/a%20b.jpg");
    let t = ep.target(
        S3UrlStyle::Auto,
        "eu-west-1",
        Some("my-bucket"),
        None,
        &q(&[("prefix", "a b/"), ("delimiter", "/")]),
    );
    assert_eq!(t.url, "https://my-bucket.s3.eu-west-1.amazonaws.com/?delimiter=%2F&prefix=a%20b%2F");
    assert_eq!(t.canonical_uri, "/");
    let t = ep.target(S3UrlStyle::Auto, "us-east-1", None, None, &[]);
    assert_eq!(t.url, "https://s3.us-east-1.amazonaws.com/");
    let ep2 = Endpoint::parse("s3.amazonaws.com", 0, false).unwrap();
    assert_eq!(ep2, ep);
}

#[test]
fn aws_path_style_and_dotted_buckets() {
    let ep = Endpoint::parse("https://s3.eu-central-1.amazonaws.com", 0, false).unwrap();
    assert_eq!(ep.host_region.as_deref(), Some("eu-central-1"));
    assert_eq!(ep.region_for_site("us-east-1"), "eu-central-1");
    assert_eq!(ep.region_for_site(""), "eu-central-1");
    assert_eq!(ep.region_for_site("eu-west-2"), "eu-west-2");
    let t = ep.target(S3UrlStyle::Auto, "eu-central-1", Some("my.dotted.bucket"), Some("k"), &[]);
    assert_eq!(t.url, "https://s3.eu-central-1.amazonaws.com/my.dotted.bucket/k");
    let t = ep.target(S3UrlStyle::Path, "eu-central-1", Some("plain"), Some("k"), &[]);
    assert_eq!(t.url, "https://s3.eu-central-1.amazonaws.com/plain/k");
    assert_eq!(t.canonical_uri, "/plain/k");
    let t = ep.target(S3UrlStyle::Auto, "eu-central-1", Some("Upper_Case"), Some("k"), &[]);
    assert_eq!(t.url, "https://s3.eu-central-1.amazonaws.com/Upper_Case/k");
    let http = Endpoint::parse("s3.eu-central-1.amazonaws.com", 0, true).unwrap();
    let t = http.target(S3UrlStyle::Auto, "eu-central-1", Some("my.dotted.bucket"), Some("k"), &[]);
    assert_eq!(t.url, "http://my.dotted.bucket.s3.eu-central-1.amazonaws.com/k");
}

#[test]
fn aws_endpoint_variants() {
    let cases = [
        ("s3-eu-west-1.amazonaws.com", "s3", Some("eu-west-1")),
        ("s3.dualstack.ap-south-1.amazonaws.com", "s3.dualstack", Some("ap-south-1")),
        ("s3-fips.us-gov-west-1.amazonaws.com", "s3-fips", Some("us-gov-west-1")),
        ("s3-external-1.amazonaws.com", "s3", Some("us-east-1")),
        ("s3.cn-north-1.amazonaws.com.cn", "s3", Some("cn-north-1")),
    ];
    for (host, prefix, region) in cases {
        let ep = Endpoint::parse(host, 0, false).unwrap();
        match &ep.provider {
            Provider::Aws { prefix: p, .. } => assert_eq!(p, prefix, "{host}"),
            other => panic!("{host}: {other:?}"),
        }
        assert_eq!(ep.host_region.as_deref(), region, "{host}");
    }
    let ep = Endpoint::parse("s3.cn-north-1.amazonaws.com.cn", 0, false).unwrap();
    assert_eq!(ep.service_host("cn-northwest-1"), "s3.cn-northwest-1.amazonaws.com.cn");
    let accel = Endpoint::parse("s3-accelerate.amazonaws.com", 0, false).unwrap();
    assert_eq!(accel.provider, Provider::VirtualHost);
    let t = accel.target(S3UrlStyle::Auto, "us-east-1", Some("fast-bucket"), Some("k"), &[]);
    assert_eq!(t.url, "https://fast-bucket.s3-accelerate.amazonaws.com/k");
}

#[test]
fn other_providers() {
    let do_ = Endpoint::parse("nyc3.digitaloceanspaces.com", 0, false).unwrap();
    assert_eq!(do_.provider, Provider::VirtualHost);
    assert_eq!(do_.region_for_site("us-east-1"), "nyc3");
    let t = do_.target(S3UrlStyle::Auto, "nyc3", Some("space"), Some("a/b"), &[]);
    assert_eq!(t.url, "https://space.nyc3.digitaloceanspaces.com/a/b");
    let b2 = Endpoint::parse("https://s3.us-west-004.backblazeb2.com", 0, false).unwrap();
    assert_eq!(b2.provider, Provider::Generic);
    assert_eq!(b2.region_for_site(""), "us-west-004");
    let t = b2.target(S3UrlStyle::Auto, "us-west-004", Some("bkt"), Some("k"), &[]);
    assert_eq!(t.url, "https://s3.us-west-004.backblazeb2.com/bkt/k");
    let wasabi = Endpoint::parse("s3.eu-central-1.wasabisys.com", 0, false).unwrap();
    assert_eq!(wasabi.region_for_site("us-east-1"), "eu-central-1");
    let r2 = Endpoint::parse("https://0123abcd.r2.cloudflarestorage.com", 0, false).unwrap();
    assert_eq!(r2.region_for_site("us-east-1"), "auto");
    let t = r2.target(S3UrlStyle::Auto, "auto", Some("bkt"), Some("k"), &[]);
    assert_eq!(t.url, "https://0123abcd.r2.cloudflarestorage.com/bkt/k");
    let custom = Endpoint::parse("storage.example.com", 0, false).unwrap();
    let t = custom.target(S3UrlStyle::Auto, "us-east-1", Some("bkt"), Some("k"), &[]);
    assert_eq!(t.url, "https://storage.example.com/bkt/k");
    let t = custom.target(S3UrlStyle::VirtualHost, "us-east-1", Some("bkt"), Some("k"), &[]);
    assert_eq!(t.url, "https://bkt.storage.example.com/k");
    assert_eq!(t.host, "bkt.storage.example.com");
    assert_eq!(t.canonical_uri, "/k");
}

#[test]
fn bare_hosts_ports_and_localhost() {
    let ep = Endpoint::parse("minio.lan", 9000, true).unwrap();
    assert!(!ep.https);
    assert_eq!(ep.port, Some(9000));
    let t = ep.target(S3UrlStyle::Auto, "us-east-1", Some("bkt"), Some("k"), &[]);
    assert_eq!(t.url, "http://minio.lan:9000/bkt/k");
    let ep = Endpoint::parse("https://localhost", 0, false).unwrap();
    let t = ep.target(S3UrlStyle::Auto, "us-east-1", Some("bkt"), Some("k"), &[]);
    assert_eq!(t.url, "https://localhost/bkt/k");
    let ep = Endpoint::parse("nyc3.digitaloceanspaces.com:8443", 0, false).unwrap();
    let t = ep.target(S3UrlStyle::Auto, "nyc3", Some("bkt"), Some("k"), &[]);
    assert_eq!(t.url, "https://nyc3.digitaloceanspaces.com:8443/bkt/k");
    let ep = Endpoint::parse("https://s3.example.com:443/ignored/path", 0, false).unwrap();
    assert_eq!(ep.port, None);
    assert_eq!(ep.host, "s3.example.com");
    let ep = Endpoint::parse("http://[::1]:9000", 0, false).unwrap();
    assert_eq!(ep.host, "::1");
    let t = ep.target(S3UrlStyle::VirtualHost, "us-east-1", Some("bkt"), Some("k"), &[]);
    assert_eq!(t.url, "http://[::1]:9000/bkt/k");
    assert_eq!(t.host, "[::1]:9000");
    let ep = Endpoint::parse("10.0.0.5", 0, false).unwrap();
    let t = ep.target(S3UrlStyle::VirtualHost, "us-east-1", Some("bkt"), Some("k"), &[]);
    assert_eq!(t.url, "https://10.0.0.5/bkt/k");
    assert!(Endpoint::parse("host:notaport", 0, false).is_err());
}

#[test]
fn special_characters_in_keys() {
    let ep = Endpoint::parse("http://127.0.0.1:9000", 0, false).unwrap();
    let cases = [
        ("a b", "/b/a%20b"),
        ("plus+sign", "/b/plus%2Bsign"),
        ("100%", "/b/100%25"),
        ("hash#tag", "/b/hash%23tag"),
        ("what?", "/b/what%3F"),
        ("tilde~", "/b/tilde~"),
        ("ünï/файл", "/b/%C3%BCn%C3%AF/%D1%84%D0%B0%D0%B9%D0%BB"),
        ("x&y=z;w,v'\"<>", "/b/x%26y%3Dz%3Bw%2Cv%27%22%3C%3E"),
    ];
    for (key, uri) in cases {
        let t = ep.target(S3UrlStyle::Path, "us-east-1", Some("b"), Some(key), &[]);
        assert_eq!(t.canonical_uri, uri, "{key}");
        assert_eq!(t.url, format!("http://127.0.0.1:9000{uri}"));
    }
}

#[test]
fn bucket_names_and_regions_from_hosts() {
    for ok in ["abc", "my-bucket", "my.bucket.1", "a1b"] {
        assert!(dns_compatible(ok), "{ok}");
    }
    for bad in ["ab", "My-Bucket", "under_score", "-start", "end-", "a..b", "a.-b", "192.168.1.1", &"x".repeat(64)] {
        assert!(!dns_compatible(bad), "{bad}");
    }
    assert_eq!(region_from_endpoint_host("examplebucket.s3-eu-west-1.amazonaws.com").as_deref(), Some("eu-west-1"));
    assert_eq!(region_from_endpoint_host("bucket.s3.ap-southeast-2.amazonaws.com").as_deref(), Some("ap-southeast-2"));
    assert_eq!(region_from_endpoint_host("s3.us-west-2.amazonaws.com").as_deref(), Some("us-west-2"));
    assert_eq!(region_from_endpoint_host("minio.example.com"), None);
}

#[test]
fn deterministic_part_sizes() {
    assert_eq!(part_size_for(100 * MIB, 8 * MIB), 8 * MIB);
    assert_eq!(part_size_for(0, 8 * MIB), 8 * MIB);
    assert_eq!(part_size_for(23 * MIB, 5 * MIB), 5 * MIB);
    assert_eq!(part_size_for(80_000 * MIB, 8 * MIB), 8 * MIB);
    assert_eq!(part_size_for(80_000 * MIB + 1, 8 * MIB), 9 * MIB);
    for total in [1u64 << 40, 5u64 << 40, (5u64 << 40) - 12345, 123_456_789_012] {
        let p = part_size_for(total, 8 * MIB);
        assert_eq!(p % MIB, 0);
        assert!(total.div_ceil(p) <= MAX_PARTS, "{total}");
        assert!(p <= 5 * 1024 * MIB);
        assert_eq!(p, part_size_for(total, 8 * MIB));
    }
}

#[test]
fn dates() {
    assert_eq!(time::amz_date(0), "19700101T000000Z");
    assert_eq!(time::amz_date(1_369_353_600), "20130524T000000Z");
    assert_eq!(time::amz_date(1_440_938_160), "20150830T123600Z");
    assert_eq!(time::amz_date(951_782_400), "20000229T000000Z");
    assert_eq!(time::parse_iso8601("2013-05-24T00:00:00.000Z"), Some(1_369_353_600));
    assert_eq!(time::parse_iso8601("2015-08-30T12:36:00Z"), Some(1_440_938_160));
    assert_eq!(time::parse_iso8601("2015-08-30T14:36:00+02:00"), Some(1_440_938_160));
    assert_eq!(time::parse_iso8601("garbage"), None);
    assert_eq!(time::parse_iso8601("2013-05-24T00:00:0\u{fc}0Z"), None);
    assert_eq!(time::parse_http_date("Fri, 24 May 2013 00:00:00 GMT"), Some(1_369_353_600));
    assert_eq!(time::parse_http_date("Sun, 30 Aug 2015 12:36:00 GMT"), Some(1_440_938_160));
    assert_eq!(time::parse_http_date("Sun, 30 Foo 2015 12:36:00 GMT"), None);
    for days in [-1000i64, 0, 10_957, 20_000, 2_932_896] {
        let (y, m, d) = time::civil_from_days(days);
        assert_eq!(time::days_from_civil(y, m, d), days);
    }
}

#[test]
fn xml_parsing_and_url_decoding() {
    let doc = xml::parse(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Name>b</Name><Contents><Key>a &amp; b&#x3c;&#62;.txt</Key><Size>5</Size></Contents><Contents><Key><![CDATA[c]]></Key><Size>0</Size></Contents><IsTruncated>false</IsTruncated><Empty/></ListBucketResult>",
    )
    .unwrap();
    assert_eq!(doc.name, "ListBucketResult");
    let keys: Vec<&str> = doc.children("Contents").filter_map(|c| c.text_of("Key")).collect();
    assert_eq!(keys, vec!["a & b<>.txt", "c"]);
    assert_eq!(doc.text_of("IsTruncated"), Some("false"));
    assert!(doc.child("Empty").is_some());
    assert!(xml::parse("<a><b></a>").is_err());
    assert_eq!(xml::escape("\"x\"&<y>"), "&quot;x&quot;&amp;&lt;y&gt;");
    assert_eq!(xml::url_decode("a+b%2Bc%20d%25%D1%84"), "a b+c d%ф");
    assert_eq!(xml::url_decode("trailing%2"), "trailing%2");
}

#[test]
fn checksum_from_etags() {
    let head = |etag: &str, size: u64, part_size: Option<u64>| HeadInfo {
        size,
        etag: etag.to_string(),
        part_size,
        ..HeadInfo::default()
    };
    let md5 = "\"900150983cd24fb0d6963f7d28e17f72\"";
    let c = checksum_from_head(&head(md5, 3, None)).unwrap();
    assert_eq!(c.kind, HashKind::Md5);
    assert_eq!(c.hex, "900150983cd24fb0d6963f7d28e17f72");
    let mp = "\"d41d8cd98f00b204e9800998ecf8427e-3\"";
    let c = checksum_from_head(&head(mp, 12 * MIB, Some(5 * MIB))).unwrap();
    assert_eq!(c.kind, HashKind::S3MultipartMd5 { part_size: 5 * MIB });
    assert_eq!(c.hex, "d41d8cd98f00b204e9800998ecf8427e-3");
    assert!(checksum_from_head(&head(mp, 12 * MIB, None)).is_none());
    assert!(checksum_from_head(&head(mp, 12 * MIB, Some(8 * MIB))).is_none());
    let one = "\"d41d8cd98f00b204e9800998ecf8427e-1\"";
    assert_eq!(checksum_from_head(&head(one, 7, None)).unwrap().kind, HashKind::S3MultipartMd5 { part_size: 7 });
    let mut kms = head(md5, 3, None);
    kms.encryption = Some("aws:kms".into());
    assert!(checksum_from_head(&kms).is_none());
    let mut sse_c = head(md5, 3, None);
    sse_c.customer_key = true;
    assert!(checksum_from_head(&sse_c).is_none());
    let mut aes = head(md5, 3, None);
    aes.encryption = Some("AES256".into());
    assert!(checksum_from_head(&aes).is_some());
    assert!(checksum_from_head(&head("\"not-an-md5\"", 3, None)).is_none());
}
