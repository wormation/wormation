//! Unpredictable values for expressions. They change on every evaluation.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::{
    Rng, RngExt, SeedableRng,
    rngs::{StdRng, SysRng},
};
use uuid::Uuid;

use crate::{ExprError, functions::invalid};

const MAX_LENGTH: i64 = 1_024;

/// A secure generator seeded by the operating system, whose failure is an error
/// here instead of the panic raised by `rand::rng()`.
fn secure() -> Result<StdRng, ExprError> {
    StdRng::try_from_rng(&mut SysRng).map_err(|_| invalid("secure random source unavailable"))
}

pub fn uuid(version: Option<&str>) -> Result<String, ExprError> {
    match version.unwrap_or("v4") {
        "v4" => Ok(Uuid::new_v4().to_string()),
        "v7" => Ok(Uuid::now_v7().to_string()),
        _ => Err(invalid("uuid version must be v4 or v7")),
    }
}

pub fn integer(min: i64, max: i64) -> Result<i64, ExprError> {
    if min > max {
        return Err(invalid("randomInt min must not exceed max"));
    }
    Ok(secure()?.random_range(min..=max))
}

pub fn string(length: i64, characters: Option<&str>) -> Result<String, ExprError> {
    if !(1..=MAX_LENGTH).contains(&length) {
        return Err(invalid("randomString length must be from 1 to 1,024"));
    }
    let characters: &[u8] = match characters.unwrap_or("alphanumeric") {
        "alphanumeric" => b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
        "letters" => b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz",
        "digits" => b"0123456789",
        "hex" => b"0123456789abcdef",
        _ => {
            return Err(invalid(
                "randomString characters must be alphanumeric, letters, digits or hex",
            ));
        }
    };
    let mut rng = secure()?;
    Ok((0..length)
        .map(|_| char::from(characters[rng.random_range(0..characters.len())]))
        .collect())
}

pub fn token(bytes: i64) -> Result<String, ExprError> {
    if !(16..=128).contains(&bytes) {
        return Err(invalid("randomToken bytes must be from 16 to 128"));
    }
    let mut data = vec![0; bytes as usize];
    secure()?.fill_bytes(&mut data);
    Ok(URL_SAFE_NO_PAD.encode(data))
}
