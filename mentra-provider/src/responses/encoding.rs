//! Convert the public, serializable compression choice into a supported
//! HTTP body encoder before asking a credential source to do any work.

use crate::{ProviderError, ResponsesRequestCompression as Compression};
use reqwest::RequestBuilder;
use serde_json::Value;

#[derive(Clone, Copy)]
pub(super) enum HttpEncoding {
    Json,
    #[cfg(feature = "responses-zstd")]
    Zstd,
}

impl TryFrom<Compression> for HttpEncoding {
    type Error = ProviderError;

    fn try_from(choice: Compression) -> Result<Self, Self::Error> {
        match choice {
            Compression::None => Ok(Self::Json),
            #[cfg(feature = "responses-zstd")]
            Compression::Zstd => Ok(Self::Zstd),
            #[cfg(not(feature = "responses-zstd"))]
            Compression::Zstd => Err(ProviderError::UnsupportedCapability(
                "enable responses-zstd for compressed Responses HTTP requests".into(),
            )),
        }
    }
}

impl HttpEncoding {
    pub(super) fn apply(
        self,
        request: RequestBuilder,
        body: &Value,
    ) -> Result<RequestBuilder, ProviderError> {
        match self {
            Self::Json => Ok(request.json(body)),
            #[cfg(feature = "responses-zstd")]
            Self::Zstd => {
                let bytes = serde_json::to_vec(body).map_err(ProviderError::Serialize)?;
                let compressed =
                    zstd::stream::encode_all(bytes.as_slice(), 3).map_err(|error| {
                        ProviderError::InvalidRequest(format!(
                            "failed to compress responses request: {error}"
                        ))
                    })?;
                Ok(request
                    .header(http::header::CONTENT_ENCODING, "zstd")
                    .header(http::header::CONTENT_TYPE, "application/json")
                    .body(compressed))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "responses-zstd")]
    #[test]
    fn explicitly_compressed_body_round_trips() {
        let payload = serde_json::json!({"model":"fixture","input":"sample"});
        let builder = reqwest::Client::new().post("http://localhost/v1/responses");
        let request = HttpEncoding::try_from(Compression::Zstd)
            .unwrap()
            .apply(builder, &payload)
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(request.headers()[http::header::CONTENT_ENCODING], "zstd");
        assert_eq!(
            request.headers()[http::header::CONTENT_TYPE],
            "application/json"
        );
        let compressed = request.body().unwrap().as_bytes().unwrap();
        let decoded = zstd::stream::decode_all(compressed).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&decoded).unwrap(), payload);
    }

    #[cfg(not(feature = "responses-zstd"))]
    #[test]
    fn stored_zstd_configuration_stays_readable_but_explicit_use_fails() {
        let choice: Compression = serde_json::from_str(r#""zstd""#).unwrap();
        assert!(
            matches!(HttpEncoding::try_from(choice),Err(ProviderError::UnsupportedCapability(name)) if name.contains("responses-zstd"))
        );
    }
}
