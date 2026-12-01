use crate::error::{Error, Result};
use crate::style;
use serde_json::{Value, json};
pub type Response = Result<Value>;
pub fn finish(command: &str, json_mode: bool, result: Response) -> u8 {
    let code = result.as_ref().err().map_or(0, |e| e.0);
    if json_mode {
        let (data, error) = match result {
            Ok(v) => (v, Value::Null),
            Err(Error(_, id, msg, details)) => {
                let mut e = json!({"code":id,"message":msg});
                if let Some(v) = details {
                    e["details"] = v
                }
                (Value::Null, e)
            }
        };
        println!(
            "{}",
            json!({"schema_version":1,"command":command,"ok":code==0,"data":data,"error":error})
        );
    } else if let Err(e) = result {
        eprintln!(
            "{}: {}",
            style::stderr_error(e.1),
            style::stderr_primary(e.2)
        )
    }
    code
}
