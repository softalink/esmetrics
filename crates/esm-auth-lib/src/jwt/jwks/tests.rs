//! Ports of `lib/jwt/jwks_test.go`.
use super::super::key::PublicKey;
use super::*;

#[test]
fn parse_jwks_rsa() {
    let f = |response: &str| {
        let pool = parse_jwks(response.as_bytes()).unwrap();
        assert_eq!(pool.vs.len(), 1);
        let v = &pool.vs[0];
        assert_eq!(v.alg, Algorithm::Rs256);
        assert_ne!(v.kid, "");
        let PublicKey::Rsa(key) = &v.key else { panic!("expected an RSA key, got {:?}", v.key) };
        assert_eq!(key.exponent, 65537);
    };

    f(r#"
{
    "keys": [
        {
            "kty": "RSA",
            "alg": "RS256",
            "use": "sig",
            "kid": "9c4d20a55ea37499b9f507f913566e5c",
            "e": "AQAB",
            "n": "yfAcjabVvhgdyNWI-2GDNX_yfrKI7dpBHJ1y2qTOTOFSZ1yN2d_bTiO-Xf6iB392xr7rfwmSUBDPqRY596PKAqVGeq7mgBBNBqJ8WJkBlbqXScAPgbzIH38TmaPilBczUIVOs426gdK3cBjFGarNssMqrn2DaNyW2VXNNUuC4yCcr5HLeChIHWejVFNJTVHrqE7ozYxt3YgNW8j3AuwIlUROxLCS8y-bgZtHLeiRcWGZpN6QeKAeWF28p_HdP1-N9_nznVlY09bpNQSWt_mdeuC7Jpy6ZkFX_396IOH9eG8OWku6Se091uEaJ8E96R1mg8MkOgCMOLt5H11AM9w5Bw8jlu_lWJTi-ugMU9hsEqkVeMLUN9UPiKzwtQbGotfaxkKqwcj5GAcTQMPdczgNykpA4RytwMS-2xkPvmb97Ezr6vbWrrfR_fY2Tu9WngTrJcMWCNri_8knIxeq6CpC8jrdzCdCcwB75PmZI6Jt-C18KYlfDEVmaOa0Kdd1yYobccIHBr2VL90BqrOyDiOscnQ4nBg5LA2haZ1QJXsvcjFka6bu1d2Q9PF3czEUjXMXQrId3hftOqJLRHjHgcc_mq5SgzLKmyXyHhRaaT90v7OnlJDEptrAyM6K3fqZvgKqbS0l94o6pwg6Pu5VpuKpy3oJjHUfjm8xbiaUcL13N6s"
        }
    ]
}
"#);

    // Example key from https://www.rfc-editor.org/rfc/rfc7517#appendix-A.1
    f(r#"
{
    "keys": [
        {
            "kty": "RSA",
            "alg": "RS256",
            "kid": "2011-04-29",
            "e": "AQAB",
            "n": "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw"
        }
    ]
}
"#);
}

#[test]
fn parse_jwks_ec() {
    // Example key from https://www.rfc-editor.org/rfc/rfc7517#appendix-A.1
    let pool = parse_jwks(
        r#"
{
    "keys": [
        {
            "kty": "EC",
            "kid": "1",
            "crv": "P-256",
            "y": "4Etl6SRW2YiLUrN5vfvVHuhp7x8PxltmWWlbbM4IFyM",
            "x": "MKBCTNIcKUSDii11ySs3526iDZ8AiTo7Tu6KPAqv7D4"
        }
    ]
}
"#
        .as_bytes(),
    )
    .unwrap();
    assert_eq!(pool.vs.len(), 1);
    assert!(matches!(pool.vs[0].key, PublicKey::Ecdsa(_)), "expected an ECDSA key, got {:?}", pool.vs[0].key);
}

#[test]
fn parse_jwks_skip_non_sig_keys() {
    // JWKS response with sig, enc, and unknown use keys; only sig must be kept.
    let pool = parse_jwks(r#"
{
    "keys": [
        {
            "kid": "sig-key",
            "kty": "RSA",
            "alg": "RS256",
            "use": "sig",
            "n": "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw",
            "e": "AQAB"
        },
        {
            "kid": "enc-key",
            "kty": "RSA",
            "alg": "RSA-OAEP",
            "use": "enc",
            "n": "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw",
            "e": "AQAB"
        },
        {
            "kid": "wrap-key",
            "kty": "RSA",
            "alg": "RSA-OAEP",
            "use": "wrap",
            "n": "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw",
            "e": "AQAB"
        }
    ]
}"#.as_bytes()).unwrap();
    assert_eq!(pool.vs.len(), 1, "non-sig keys should be skipped");
    assert_eq!(pool.vs[0].kid, "sig-key");
    assert_eq!(pool.vs[0].alg, Algorithm::Rs256);
}

#[test]
fn parse_jwks_sig_with_unsupported_alg() {
    // use=sig with unsupported alg must fail fast
    let err = parse_jwks(r#"
{
    "keys": [
        {
            "kid": "bad-alg",
            "kty": "RSA",
            "alg": "RS1",
            "use": "sig",
            "n": "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw",
            "e": "AQAB"
        }
    ]
}"#.as_bytes()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "jwks key with use=sig has unsupported alg RS1; supported [RS256 RS384 RS512], [PS256 PS384 PS512]"
    );
}

#[test]
fn parse_jwks_skip_unsupported_keys() {
    // Keys with unsupported kty or crv must be ignored, see https://www.rfc-editor.org/rfc/rfc7517#section-5
    // See https://github.com/VictoriaMetrics/VictoriaMetrics/issues/11748
    let pool = parse_jwks(r#"
{
    "keys": [
        {
            "kid": "rsa1",
            "kty": "RSA",
            "alg": "RS256",
            "use": "sig",
            "n": "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw",
            "e": "AQAB"
        },
        {
            "kid": "ed1",
            "kty": "OKP",
            "crv": "Ed25519",
            "alg": "EdDSA",
            "use": "sig",
            "x": "11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo"
        },
        {
            "kid": "k1",
            "kty": "EC",
            "crv": "secp256k1",
            "alg": "ES256K",
            "use": "sig",
            "x": "MKBCTNIcKUSDii11ySs3526iDZ8AiTo7Tu6KPAqv7D4",
            "y": "4Etl6SRW2YiLUrN5vfvVHuhp7x8PxltmWWlbbM4IFyM"
        }
    ]
}"#.as_bytes()).unwrap();
    assert_eq!(pool.vs.len(), 1, "unsupported keys should be skipped");
    assert_eq!(pool.vs[0].kid, "rsa1");
}

#[test]
fn parse_jwks_skip_invalid_keys() {
    // Keys with missing required members or invalid values must be ignored, see https://www.rfc-editor.org/rfc/rfc7517#section-5
    let f = |invalid_key: &str| {
        let head = r#"
{
    "keys": [
        {
            "kid": "rsa1",
            "kty": "RSA",
            "alg": "RS256",
            "use": "sig",
            "n": "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw",
            "e": "AQAB"
        },
        "#;
        let tail = r"
    ]
}";
        let pool = parse_jwks([head, invalid_key, tail].concat().as_bytes()).unwrap();
        assert_eq!(pool.vs.len(), 1, "invalid key should be skipped: {invalid_key}");
        assert_eq!(pool.vs[0].kid, "rsa1");
    };

    // RSA key without n
    f(r#"{"kid": "bad", "kty": "RSA", "alg": "RS256", "use": "sig", "e": "AQAB"}"#);
    // RSA key with malformed e
    f(
        r#"{"kid": "bad", "kty": "RSA", "alg": "RS256", "use": "sig", "e": "!!!", "n": "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw"}"#,
    );
    // RSA key with zero exponent
    f(
        r#"{"kid": "bad", "kty": "RSA", "alg": "RS256", "use": "sig", "e": "AA", "n": "0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw"}"#,
    );
    // EC key without crv
    f(
        r#"{"kid": "bad", "kty": "EC", "use": "sig", "x": "MKBCTNIcKUSDii11ySs3526iDZ8AiTo7Tu6KPAqv7D4", "y": "4Etl6SRW2YiLUrN5vfvVHuhp7x8PxltmWWlbbM4IFyM"}"#,
    );
    // EC key with unsupported crv and without x, y
    f(r#"{"kid": "bad", "kty": "EC", "crv": "secp256k1", "use": "sig"}"#);
    // EC key with unsupported crv and malformed x
    f(
        r#"{"kid": "bad", "kty": "EC", "crv": "secp256k1", "use": "sig", "x": "!!!", "y": "4Etl6SRW2YiLUrN5vfvVHuhp7x8PxltmWWlbbM4IFyM"}"#,
    );
    // EC key without y
    f(
        r#"{"kid": "bad", "kty": "EC", "crv": "P-256", "use": "sig", "x": "MKBCTNIcKUSDii11ySs3526iDZ8AiTo7Tu6KPAqv7D4"}"#,
    );
    // EC key with malformed y
    f(
        r#"{"kid": "bad", "kty": "EC", "crv": "P-256", "use": "sig", "x": "MKBCTNIcKUSDii11ySs3526iDZ8AiTo7Tu6KPAqv7D4", "y": "!!!"}"#,
    );
    // EC key with x, y not on the curve
    f(
        r#"{"kid": "bad", "kty": "EC", "crv": "P-256", "use": "sig", "x": "MKBCTNIcKUSDii11ySs3526iDZ8AiTo7Tu6KPAqv7D4", "y": "4Etl6SRW2YiLUrN5vfvVHuhp7x8PxltmWWlbbM4IFyA"}"#,
    );
}

#[test]
fn parse_multiple_keys() {
    // Microsoft JWKS keys
    // https://login.microsoftonline.com/common/discovery/v2.0/keys
    let pool = parse_jwks(include_bytes!("testdata/microsoft.json")).unwrap();
    // `alg` isn't set, so every key has verifiers for all the RSA algorithms
    assert_eq!(pool.vs.len(), 48);
    for v in &pool.vs {
        assert!(matches!(v.key, PublicKey::Rsa(_)), "expected an RSA key, got {:?}", v.key);
    }
}
