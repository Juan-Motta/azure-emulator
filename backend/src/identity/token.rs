use super::{Result, Role, TENANT, TTL};
use aws_lc_rs::{
    encoding::AsDer,
    rand::SystemRandom,
    rsa::{KeyPair, KeySize},
    signature::{KeyPair as _, RSA_PKCS1_SHA256},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use jsonwebtoken::{
    Algorithm, DecodingKey, Header, Validation, decode, get_current_timestamp,
    jwk::{Jwk, PublicKeyUse, ThumbprintHash},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

pub(super) fn generate() -> Result<Vec<u8>> {
    Ok(KeyPair::generate(KeySize::Rsa2048)?
        .as_der()?
        .as_ref()
        .to_vec())
}

pub(super) struct Signer {
    key: KeyPair,
    jwk: Jwk,
    pub(super) verifier: Arc<Verifier>,
}

// Services receive only public verification material, never the signing key.
pub struct Verifier {
    key: DecodingKey,
    kid: String,
    issuer: String,
}

impl Signer {
    pub(super) fn new(der: &[u8], issuer: String) -> Result<Self> {
        let key = KeyPair::from_pkcs8(der)?;
        let public = DecodingKey::from_rsa_der(key.public_key().as_ref());
        let mut jwk = Jwk::from_decoding_key(&public, Some(Algorithm::RS256))?;
        let kid = jwk.thumbprint(ThumbprintHash::SHA256)?;
        jwk.common.key_id = Some(kid.clone());
        jwk.common.public_key_use = Some(PublicKeyUse::Signature);
        let verifier = Arc::new(Verifier {
            key: DecodingKey::from_jwk(&jwk)?,
            kid,
            issuer,
        });
        Ok(Self { key, jwk, verifier })
    }

    pub(super) fn jwks(&self) -> Value {
        json!({"keys": [&self.jwk]})
    }

    pub(super) fn issue(&self, client_id: &str, audience: &str, role: Role) -> Result<String> {
        let mut header = Header::new(Algorithm::RS256);
        header.kid.clone_from(&self.jwk.common.key_id);
        let now = get_current_timestamp();
        self.sign(
            &header,
            &json!({
                "role": role, "iss": self.verifier.issuer, "aud": audience, "sub": client_id, "azp": client_id,
                "tid": TENANT, "ver": "2.0", "jti": Uuid::new_v4().to_string(),
                "iat": now, "nbf": now, "exp": now + TTL
            }),
        )
    }

    // Sign with the loaded PKCS#8 key; jsonwebtoken's RSA encoder expects PKCS#1 DER.
    fn sign(&self, header: &Header, claims: &Value) -> Result<String> {
        let header = URL_SAFE_NO_PAD.encode(serde_json::to_vec(header)?);
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims)?);
        let input = format!("{header}.{payload}");
        let mut signature = vec![0; self.key.public_modulus_len()];
        self.key.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            input.as_bytes(),
            &mut signature,
        )?;
        Ok(format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature)))
    }
}

impl Verifier {
    pub fn authority(&self) -> &str {
        self.issuer.trim_end_matches("/v2.0")
    }

    pub fn verify(&self, token: &str, audiences: &[&str]) -> Result<Role> {
        #[derive(Deserialize)]
        struct Claims {
            role: Role,
            sub: String,
            azp: String,
            tid: String,
            ver: String,
            jti: String,
            iat: u64,
            nbf: u64,
            exp: u64,
        }
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_required_spec_claims(&["iss", "aud", "exp", "nbf", "sub"]);
        validation.set_issuer(&[&self.issuer]);
        validation.set_audience(audiences);
        validation.validate_nbf = true;
        validation.leeway = 0;
        let data = decode::<Claims>(token, &self.key, &validation)?;
        let claims = data.claims;
        if data.header.kid.as_deref() != Some(self.kid.as_str())
            || claims.tid != TENANT
            || claims.ver != "2.0"
            || claims.sub.is_empty()
            || claims.sub != claims.azp
            || claims.jti.is_empty()
            || claims.iat != claims.nbf
            || claims.exp.checked_sub(claims.iat) != Some(TTL)
            || claims.exp <= get_current_timestamp()
        {
            return Err("invalid local access token".into());
        }
        Ok(claims.role)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jwks_and_tokens_survive_reload() -> Result<()> {
        let der = generate()?;
        let signer = Signer::new(&der, "issuer".into())?;
        let restored = Signer::new(&der, "issuer".into())?;
        assert_eq!(signer.jwks(), restored.jwks());
        let key = &restored.jwks()["keys"][0];
        assert_eq!(key["kty"], "RSA");
        assert_eq!(key["alg"], "RS256");
        assert_eq!(key["use"], "sig");
        assert_eq!(key.as_object().unwrap().len(), 6);
        let token = signer.issue("app", "api", Role::Reader)?;
        assert!(matches!(
            restored.verifier.verify(&token, &["api"])?,
            Role::Reader
        ));
        let public = DecodingKey::from_jwk(&serde_json::from_value(key.clone())?)?;
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_audience(&["api"]);
        let read = |jwt| decode::<Value>(jwt, &public, &validation);
        let data = read(&token)?;
        assert_eq!(data.header.kid.as_deref(), key["kid"].as_str());
        let claims = data.claims;
        assert_eq!(claims["iss"], "issuer");
        assert_eq!(claims["tid"], TENANT);
        assert_eq!(claims["sub"], "app");
        assert_eq!(claims["azp"], "app");
        assert_eq!(claims["ver"], "2.0");
        assert_eq!(claims["nbf"], claims["iat"]);
        assert_eq!(claims["exp"], claims["iat"].as_u64().unwrap() + TTL);
        assert_ne!(
            claims["jti"],
            read(&signer.issue("app", "api", Role::Reader)?)?.claims["jti"]
        );
        Ok(())
    }

    #[test]
    fn rejects_untrusted_keys_altered_tokens_and_wrong_context() -> Result<()> {
        let der = generate()?;
        let signer = Signer::new(&der, "issuer".into())?;
        let token = signer.issue("app", "api", Role::Reader)?;
        assert!(signer.verifier.verify(&token, &["other"]).is_err());
        assert!(
            Signer::new(&der, "other".into())?
                .verifier
                .verify(&token, &["api"])
                .is_err()
        );
        assert!(
            Signer::new(&generate()?, "issuer".into())?
                .verifier
                .verify(&token, &["api"])
                .is_err()
        );
        let (input, signature) = token.rsplit_once('.').unwrap();
        let mut bytes = URL_SAFE_NO_PAD.decode(signature)?;
        bytes[0] ^= 1;
        let altered = format!("{input}.{}", URL_SAFE_NO_PAD.encode(bytes));
        assert!(signer.verifier.verify(&altered, &["api"]).is_err());
        assert!(Signer::new(b"bad key", "issuer".into()).is_err());
        Ok(())
    }

    #[test]
    fn rejects_signed_invalid_headers_tenant_and_times() -> Result<()> {
        let signer = Signer::new(&generate()?, "issuer".into())?;
        let token = signer.issue("app", "api", Role::Reader)?;
        let mut parts = token.split('.');
        let header: Header =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts.next().unwrap())?)?;
        let claims: Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts.next().unwrap())?)?;
        let now = get_current_timestamp();
        for issued in [now - TTL, now + 60] {
            let mut invalid = claims.clone();
            invalid["iat"] = json!(issued);
            invalid["nbf"] = json!(issued);
            invalid["exp"] = json!(issued + TTL);
            assert!(
                signer
                    .verifier
                    .verify(&signer.sign(&header, &invalid)?, &["api"])
                    .is_err()
            );
        }
        let mut other = claims.clone();
        other["tid"] = json!("other");
        assert!(
            signer
                .verifier
                .verify(&signer.sign(&header, &other)?, &["api"])
                .is_err()
        );
        let mut wrong = header.clone();
        wrong.kid = Some("other".into());
        assert!(
            signer
                .verifier
                .verify(&signer.sign(&wrong, &claims)?, &["api"])
                .is_err()
        );
        let mut wrong = header;
        wrong.alg = Algorithm::RS512;
        assert!(
            signer
                .verifier
                .verify(&signer.sign(&wrong, &claims)?, &["api"])
                .is_err()
        );
        Ok(())
    }
}
