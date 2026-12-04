use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{self, Read, Write};
use uuid::Uuid;

pub const VERSION: u16 = 1;
pub const MAX_HEADER_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u16,
    pub request_id: Uuid,
    pub operation: Operation,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Capabilities,
    OpenNamespace {
        app_id: String,
        storage_class: Option<String>,
    },
    List {
        app_id: String,
        after_name: Option<String>,
        limit: Option<u16>,
    },
    Stat {
        app_id: String,
        name: String,
    },
    Upload {
        app_id: String,
        name: String,
        storage_class: Option<String>,
        transfer_id: Uuid,
        size_bytes: u64,
        expected_sha256: Option<String>,
    },
    Download {
        app_id: String,
        name: String,
    },
    Delete {
        app_id: String,
        name: String,
    },
    TransferStatus {
        app_id: String,
        transfer_id: Uuid,
    },
    Diagnostics,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub version: u16,
    pub request_id: Uuid,
    pub data: Option<Value>,
    pub error: Option<ProtocolError>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtocolError {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl Response {
    pub fn success(request_id: Uuid, data: Value) -> Self {
        Self {
            version: VERSION,
            request_id,
            data: Some(data),
            error: None,
        }
    }

    pub fn failure(request_id: Uuid, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            version: VERSION,
            request_id,
            data: None,
            error: Some(ProtocolError {
                code: code.into(),
                message: message.into(),
                details: None,
            }),
        }
    }
}

pub fn read_frame<R: Read>(reader: &mut R) -> io::Result<Vec<u8>> {
    let mut prefix = [0u8; 4];
    reader.read_exact(&mut prefix)?;
    let length = u32::from_be_bytes(prefix) as usize;
    if length == 0 || length > MAX_HEADER_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "protocol frame length is invalid",
        ));
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    Ok(body)
}

pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, value: &T) -> io::Result<()> {
    let body = serde_json::to_vec(value).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "protocol value cannot be encoded",
        )
    })?;
    if body.is_empty() || body.len() > MAX_HEADER_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "protocol frame exceeds the size limit",
        ));
    }
    writer.write_all(&(body.len() as u32).to_be_bytes())?;
    writer.write_all(&body)?;
    writer.flush()
}

pub fn decode_request(bytes: &[u8]) -> io::Result<Request> {
    let request: Request = serde_json::from_slice(bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "protocol request is malformed"))?;
    if request.version != VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "protocol version is unsupported",
        ));
    }
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn framed_requests_round_trip_and_reject_oversized_headers() {
        let request = Request {
            version: VERSION,
            request_id: Uuid::new_v4(),
            operation: Operation::Capabilities,
        };
        let mut wire = Vec::new();
        write_frame(&mut wire, &request).unwrap();
        let body = read_frame(&mut Cursor::new(wire)).unwrap();
        assert_eq!(
            decode_request(&body).unwrap().request_id,
            request.request_id
        );

        assert!(
            read_frame(&mut Cursor::new(
                (MAX_HEADER_BYTES as u32 + 1).to_be_bytes()
            ))
            .is_err()
        );
    }
}
