//! Values in PostgreSQL's binary format, the format of `typsend` and `typreceive`.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::{
    error::{BoxDynError, Error},
    types::{Json, PgInterval},
};

/// The OIDs of the built-in types the backend reads and writes.
pub mod oid {
    pub const BOOL: u32 = 16;
    pub const BYTEA: u32 = 17;
    pub const NAME: u32 = 19;
    pub const INT8: u32 = 20;
    pub const INT2: u32 = 21;
    pub const INT4: u32 = 23;
    pub const TEXT: u32 = 25;
    pub const JSON: u32 = 114;
    pub const FLOAT4: u32 = 700;
    pub const FLOAT8: u32 = 701;
    pub const UNKNOWN: u32 = 705;
    pub const BPCHAR: u32 = 1042;
    pub const VARCHAR: u32 = 1043;
    pub const TIMESTAMPTZ: u32 = 1184;
    pub const INTERVAL: u32 = 1186;
    pub const VOID: u32 = 2278;
    pub const UUID: u32 = 2950;
    pub const JSONB: u32 = 3802;
    pub const BOOL_ARRAY: u32 = 1000;
    pub const BYTEA_ARRAY: u32 = 1001;
    pub const INT2_ARRAY: u32 = 1005;
    pub const INT4_ARRAY: u32 = 1007;
    pub const TEXT_ARRAY: u32 = 1009;
    pub const INT8_ARRAY: u32 = 1016;
    pub const FLOAT4_ARRAY: u32 = 1021;
    pub const FLOAT8_ARRAY: u32 = 1022;
    pub const TIMESTAMPTZ_ARRAY: u32 = 1185;
    pub const INTERVAL_ARRAY: u32 = 1187;
    pub const UUID_ARRAY: u32 = 2951;
    pub const JSONB_ARRAY: u32 = 3807;
}

/// Microseconds from the Unix epoch to PostgreSQL's epoch, 2000-01-01 00:00:00 UTC.
const PG_EPOCH_MICROS: i64 = 946_684_800_000_000;

/// The PostgreSQL type of a Rust type.
pub trait Type {
    /// The OID of the type, resolved through the installed engine for a type
    /// that has no fixed OID.
    ///
    /// # Errors
    /// If the engine cannot resolve the type.
    fn type_oid() -> Result<u32, Error>;
}

/// The PostgreSQL array type whose elements are of a Rust type.
pub trait PgHasArrayType {
    /// The OID of the array type.
    ///
    /// # Errors
    /// If the engine cannot resolve the type.
    fn array_type_oid() -> Result<u32, Error>;
}

/// Whether an encoded value is SQL `NULL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IsNull {
    Yes,
    No,
}

/// A value that can be bound as a parameter.
pub trait Encode {
    /// Appends the value to `buf` in binary format.
    ///
    /// # Errors
    /// If the value cannot be encoded.
    fn encode_by_ref(&self, buf: &mut Vec<u8>) -> Result<IsNull, BoxDynError>;
}

/// A value that can be read from a column.
pub trait Decode: Sized {
    /// Reads the value from its binary format, `None` being SQL `NULL`; `oid`
    /// is the type of the column.
    ///
    /// # Errors
    /// If the bytes are not a value of this type.
    fn decode(value: Option<&[u8]>, oid: u32) -> Result<Self, BoxDynError>;
}

/// The error of decoding SQL `NULL` into a type that cannot hold it.
#[derive(Debug, thiserror::Error)]
#[error("unexpected null; try decoding as an `Option`")]
pub struct UnexpectedNullError;

fn not_null(value: Option<&[u8]>) -> Result<&[u8], BoxDynError> {
    value.ok_or_else(|| UnexpectedNullError.into())
}

fn fixed<const N: usize>(value: Option<&[u8]>, what: &str) -> Result<[u8; N], BoxDynError> {
    let bytes = not_null(value)?;
    bytes
        .try_into()
        .map_err(|_| format!("expected {N} bytes for {what}, got {}", bytes.len()).into())
}

fn expect_oid(oid: u32, accepted: &[u32], what: &str) -> Result<(), BoxDynError> {
    if accepted.contains(&oid) {
        Ok(())
    } else {
        Err(format!(
            "mismatched types; Rust type `{what}` is not compatible with SQL type OID {oid}"
        )
        .into())
    }
}

macro_rules! scalar {
    ($t:ty, $oid:expr, $array:expr) => {
        impl Type for $t {
            fn type_oid() -> Result<u32, Error> {
                Ok($oid)
            }
        }
        impl PgHasArrayType for $t {
            fn array_type_oid() -> Result<u32, Error> {
                Ok($array)
            }
        }
    };
}

scalar!(bool, oid::BOOL, oid::BOOL_ARRAY);
scalar!(i16, oid::INT2, oid::INT2_ARRAY);
scalar!(i32, oid::INT4, oid::INT4_ARRAY);
scalar!(i64, oid::INT8, oid::INT8_ARRAY);
scalar!(f32, oid::FLOAT4, oid::FLOAT4_ARRAY);
scalar!(f64, oid::FLOAT8, oid::FLOAT8_ARRAY);
scalar!(str, oid::TEXT, oid::TEXT_ARRAY);
scalar!(String, oid::TEXT, oid::TEXT_ARRAY);
scalar!(Uuid, oid::UUID, oid::UUID_ARRAY);
scalar!(serde_json::Value, oid::JSONB, oid::JSONB_ARRAY);
scalar!(DateTime<Utc>, oid::TIMESTAMPTZ, oid::TIMESTAMPTZ_ARRAY);
scalar!(PgInterval, oid::INTERVAL, oid::INTERVAL_ARRAY);

impl Encode for bool {
    fn encode_by_ref(&self, buf: &mut Vec<u8>) -> Result<IsNull, BoxDynError> {
        buf.push(u8::from(*self));
        Ok(IsNull::No)
    }
}

impl Decode for bool {
    fn decode(value: Option<&[u8]>, oid: u32) -> Result<Self, BoxDynError> {
        expect_oid(oid, &[oid::BOOL], "bool")?;
        Ok(fixed::<1>(value, "bool")?[0] != 0)
    }
}

macro_rules! number {
    ($t:ty, $oid:expr) => {
        impl Encode for $t {
            fn encode_by_ref(&self, buf: &mut Vec<u8>) -> Result<IsNull, BoxDynError> {
                buf.extend_from_slice(&self.to_be_bytes());
                Ok(IsNull::No)
            }
        }
        impl Decode for $t {
            fn decode(value: Option<&[u8]>, oid: u32) -> Result<Self, BoxDynError> {
                expect_oid(oid, &[$oid], stringify!($t))?;
                Ok(<$t>::from_be_bytes(fixed(value, stringify!($t))?))
            }
        }
    };
}

number!(i16, oid::INT2);
number!(i32, oid::INT4);
number!(i64, oid::INT8);
number!(f32, oid::FLOAT4);
number!(f64, oid::FLOAT8);

const TEXT_OIDS: &[u32] = &[
    oid::TEXT,
    oid::VARCHAR,
    oid::BPCHAR,
    oid::NAME,
    oid::UNKNOWN,
];

impl Encode for str {
    fn encode_by_ref(&self, buf: &mut Vec<u8>) -> Result<IsNull, BoxDynError> {
        buf.extend_from_slice(self.as_bytes());
        Ok(IsNull::No)
    }
}

impl Encode for String {
    fn encode_by_ref(&self, buf: &mut Vec<u8>) -> Result<IsNull, BoxDynError> {
        self.as_str().encode_by_ref(buf)
    }
}

impl Decode for String {
    fn decode(value: Option<&[u8]>, oid: u32) -> Result<Self, BoxDynError> {
        expect_oid(oid, TEXT_OIDS, "String")?;
        Ok(std::str::from_utf8(not_null(value)?)?.to_owned())
    }
}

impl Type for [u8] {
    fn type_oid() -> Result<u32, Error> {
        Ok(oid::BYTEA)
    }
}

impl Type for Vec<u8> {
    fn type_oid() -> Result<u32, Error> {
        Ok(oid::BYTEA)
    }
}

impl PgHasArrayType for Vec<u8> {
    fn array_type_oid() -> Result<u32, Error> {
        Ok(oid::BYTEA_ARRAY)
    }
}

impl Encode for [u8] {
    fn encode_by_ref(&self, buf: &mut Vec<u8>) -> Result<IsNull, BoxDynError> {
        buf.extend_from_slice(self);
        Ok(IsNull::No)
    }
}

impl Encode for Vec<u8> {
    fn encode_by_ref(&self, buf: &mut Vec<u8>) -> Result<IsNull, BoxDynError> {
        self.as_slice().encode_by_ref(buf)
    }
}

impl Decode for Vec<u8> {
    fn decode(value: Option<&[u8]>, oid: u32) -> Result<Self, BoxDynError> {
        expect_oid(oid, &[oid::BYTEA], "Vec<u8>")?;
        Ok(not_null(value)?.to_vec())
    }
}

impl Encode for Uuid {
    fn encode_by_ref(&self, buf: &mut Vec<u8>) -> Result<IsNull, BoxDynError> {
        buf.extend_from_slice(self.as_bytes());
        Ok(IsNull::No)
    }
}

impl Decode for Uuid {
    fn decode(value: Option<&[u8]>, oid: u32) -> Result<Self, BoxDynError> {
        expect_oid(oid, &[oid::UUID], "Uuid")?;
        Ok(Uuid::from_bytes(fixed(value, "uuid")?))
    }
}

/// The version byte that starts `jsonb`'s binary format.
const JSONB_VERSION: u8 = 1;

fn encode_jsonb(value: &impl serde::Serialize, buf: &mut Vec<u8>) -> Result<IsNull, BoxDynError> {
    buf.push(JSONB_VERSION);
    serde_json::to_writer(buf, value)?;
    Ok(IsNull::No)
}

fn json_text(value: Option<&[u8]>, oid: u32) -> Result<&[u8], BoxDynError> {
    let bytes = not_null(value)?;
    match oid {
        oid::JSONB => match bytes.split_first() {
            Some((&JSONB_VERSION, text)) => Ok(text),
            _ => Err("unsupported jsonb format version".into()),
        },
        oid::JSON => Ok(bytes),
        _ => {
            Err(format!("mismatched types; JSON is not compatible with SQL type OID {oid}").into())
        }
    }
}

impl Encode for serde_json::Value {
    fn encode_by_ref(&self, buf: &mut Vec<u8>) -> Result<IsNull, BoxDynError> {
        encode_jsonb(self, buf)
    }
}

impl Decode for serde_json::Value {
    fn decode(value: Option<&[u8]>, oid: u32) -> Result<Self, BoxDynError> {
        Ok(serde_json::from_slice(json_text(value, oid)?)?)
    }
}

impl<T> Type for Json<T> {
    fn type_oid() -> Result<u32, Error> {
        Ok(oid::JSONB)
    }
}

impl<T> PgHasArrayType for Json<T> {
    fn array_type_oid() -> Result<u32, Error> {
        Ok(oid::JSONB_ARRAY)
    }
}

impl<T: serde::Serialize> Encode for Json<T> {
    fn encode_by_ref(&self, buf: &mut Vec<u8>) -> Result<IsNull, BoxDynError> {
        encode_jsonb(&self.0, buf)
    }
}

impl<T: serde::de::DeserializeOwned> Decode for Json<T> {
    fn decode(value: Option<&[u8]>, oid: u32) -> Result<Self, BoxDynError> {
        Ok(Json(serde_json::from_slice(json_text(value, oid)?)?))
    }
}

impl Encode for DateTime<Utc> {
    fn encode_by_ref(&self, buf: &mut Vec<u8>) -> Result<IsNull, BoxDynError> {
        let micros = self.timestamp_micros() - PG_EPOCH_MICROS;
        buf.extend_from_slice(&micros.to_be_bytes());
        Ok(IsNull::No)
    }
}

impl Decode for DateTime<Utc> {
    fn decode(value: Option<&[u8]>, oid: u32) -> Result<Self, BoxDynError> {
        expect_oid(oid, &[oid::TIMESTAMPTZ], "DateTime<Utc>")?;
        let micros = i64::from_be_bytes(fixed(value, "timestamptz")?);
        micros
            .checked_add(PG_EPOCH_MICROS)
            .and_then(DateTime::from_timestamp_micros)
            .ok_or_else(|| format!("timestamptz out of range: {micros}").into())
    }
}

impl Encode for PgInterval {
    fn encode_by_ref(&self, buf: &mut Vec<u8>) -> Result<IsNull, BoxDynError> {
        buf.extend_from_slice(&self.microseconds.to_be_bytes());
        buf.extend_from_slice(&self.days.to_be_bytes());
        buf.extend_from_slice(&self.months.to_be_bytes());
        Ok(IsNull::No)
    }
}

impl Decode for PgInterval {
    fn decode(value: Option<&[u8]>, oid: u32) -> Result<Self, BoxDynError> {
        expect_oid(oid, &[oid::INTERVAL], "PgInterval")?;
        let b: [u8; 16] = fixed(value, "interval")?;
        Ok(PgInterval {
            microseconds: i64::from_be_bytes(b[0..8].try_into()?),
            days: i32::from_be_bytes(b[8..12].try_into()?),
            months: i32::from_be_bytes(b[12..16].try_into()?),
        })
    }
}

impl Decode for () {
    fn decode(_: Option<&[u8]>, _: u32) -> Result<Self, BoxDynError> {
        Ok(())
    }
}

impl<T: Type + ?Sized> Type for &T {
    fn type_oid() -> Result<u32, Error> {
        T::type_oid()
    }
}

impl<T: PgHasArrayType + ?Sized> PgHasArrayType for &T {
    fn array_type_oid() -> Result<u32, Error> {
        T::array_type_oid()
    }
}

impl<T: Encode + ?Sized> Encode for &T {
    fn encode_by_ref(&self, buf: &mut Vec<u8>) -> Result<IsNull, BoxDynError> {
        (**self).encode_by_ref(buf)
    }
}

impl<T: Type> Type for Option<T> {
    fn type_oid() -> Result<u32, Error> {
        T::type_oid()
    }
}

impl<T: PgHasArrayType> PgHasArrayType for Option<T> {
    fn array_type_oid() -> Result<u32, Error> {
        T::array_type_oid()
    }
}

impl<T: Encode> Encode for Option<T> {
    fn encode_by_ref(&self, buf: &mut Vec<u8>) -> Result<IsNull, BoxDynError> {
        match self {
            Some(v) => v.encode_by_ref(buf),
            None => Ok(IsNull::Yes),
        }
    }
}

impl<T: Decode> Decode for Option<T> {
    fn decode(value: Option<&[u8]>, oid: u32) -> Result<Self, BoxDynError> {
        value.map(|v| T::decode(Some(v), oid)).transpose()
    }
}

impl<T: PgHasArrayType> Type for [T] {
    fn type_oid() -> Result<u32, Error> {
        T::array_type_oid()
    }
}

impl<T: PgHasArrayType> Type for Vec<T> {
    fn type_oid() -> Result<u32, Error> {
        T::array_type_oid()
    }
}

impl<T: Type + Encode> Encode for [T] {
    fn encode_by_ref(&self, buf: &mut Vec<u8>) -> Result<IsNull, BoxDynError> {
        let element_oid = T::type_oid()?;
        let len = i32::try_from(self.len())?;
        buf.extend_from_slice(&1_i32.to_be_bytes());
        let flags_at = buf.len();
        buf.extend_from_slice(&0_i32.to_be_bytes());
        buf.extend_from_slice(&element_oid.to_be_bytes());
        buf.extend_from_slice(&len.to_be_bytes());
        buf.extend_from_slice(&1_i32.to_be_bytes());
        let mut has_null = false;
        for element in self {
            let len_at = buf.len();
            buf.extend_from_slice(&0_i32.to_be_bytes());
            let start = buf.len();
            if element.encode_by_ref(buf)? == IsNull::Yes {
                has_null = true;
                buf.truncate(start);
                buf[len_at..start].copy_from_slice(&(-1_i32).to_be_bytes());
            } else {
                let element_len = i32::try_from(buf.len() - start)?;
                buf[len_at..start].copy_from_slice(&element_len.to_be_bytes());
            }
        }
        buf[flags_at..flags_at + 4].copy_from_slice(&i32::from(has_null).to_be_bytes());
        Ok(IsNull::No)
    }
}

impl<T: PgHasArrayType, const N: usize> Type for [T; N] {
    fn type_oid() -> Result<u32, Error> {
        T::array_type_oid()
    }
}

impl<T: Type + Encode, const N: usize> Encode for [T; N] {
    fn encode_by_ref(&self, buf: &mut Vec<u8>) -> Result<IsNull, BoxDynError> {
        self.as_slice().encode_by_ref(buf)
    }
}

impl<T: Type + Encode> Encode for Vec<T> {
    fn encode_by_ref(&self, buf: &mut Vec<u8>) -> Result<IsNull, BoxDynError> {
        self.as_slice().encode_by_ref(buf)
    }
}

fn read_i32(bytes: &[u8], at: usize) -> Result<i32, BoxDynError> {
    let b = bytes.get(at..at + 4).ok_or("truncated array")?;
    Ok(i32::from_be_bytes(b.try_into()?))
}

impl<T: Decode> Decode for Vec<T> {
    fn decode(value: Option<&[u8]>, _: u32) -> Result<Self, BoxDynError> {
        let bytes = not_null(value)?;
        let ndim = read_i32(bytes, 0)?;
        let element_oid = read_i32(bytes, 8)?.cast_unsigned();
        match ndim {
            0 => return Ok(Vec::new()),
            1 => {}
            _ => {
                return Err(
                    format!("expected a one-dimensional array, got {ndim} dimensions").into(),
                );
            }
        }
        let len = usize::try_from(read_i32(bytes, 12)?)?;
        let mut at = 20;
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            let element_len = read_i32(bytes, at)?;
            at += 4;
            if element_len < 0 {
                out.push(T::decode(None, element_oid)?);
            } else {
                let end = at + usize::try_from(element_len)?;
                let element = bytes.get(at..end).ok_or("truncated array")?;
                out.push(T::decode(Some(element), element_oid)?);
                at = end;
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embedded::engine::{DbError, Engine, Output, Param, TxId, install};

    /// Resolves the one enum the fixtures use; nothing else is ever asked of it.
    struct Fixtures;

    impl Engine for Fixtures {
        fn begin(&self, _: bool) -> Result<TxId, Box<DbError>> {
            unreachable!()
        }
        fn savepoint(&self, _: TxId) -> Result<TxId, Box<DbError>> {
            unreachable!()
        }
        fn commit(&self, _: TxId) -> Result<(), Box<DbError>> {
            unreachable!()
        }
        fn rollback(&self, _: TxId) -> Result<(), Box<DbError>> {
            unreachable!()
        }
        fn execute(&self, _: Option<TxId>, _: &str, _: &[Param]) -> Result<Output, Box<DbError>> {
            unreachable!()
        }
        fn execute_script(&self, _: Option<TxId>, _: &str) -> Result<u64, Box<DbError>> {
            unreachable!()
        }
        fn type_oid(&self, name: &str) -> Result<u32, Box<DbError>> {
            match name {
                "fx_status" => Ok(1_797_939),
                "fx_status[]" => Ok(1_797_938),
                _ => Err(Box::new(DbError::new(
                    "42704",
                    format!("type \"{name}\" does not exist"),
                ))),
            }
        }
    }

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    /// Installs the fixture engine; every test of the process shares it.
    fn fixtures() {
        let _ = install(&Fixtures);
    }

    fn encoded<T: Encode + ?Sized>(value: &T) -> Vec<u8> {
        fixtures();
        let mut buf = Vec::new();
        assert_eq!(value.encode_by_ref(&mut buf).unwrap(), IsNull::No);
        buf
    }

    /// Each expected value below is what PostgreSQL 16's `*_send` function returns
    /// for the same value, captured with `encode(<type>send(...), 'hex')`.
    #[test]
    fn scalars_match_postgresql_send_format() {
        assert_eq!(encoded(&true), hex("01"));
        assert_eq!(encoded(&-2_i16), hex("fffe"));
        assert_eq!(encoded(&70_000_i32), hex("00011170"));
        assert_eq!(encoded(&-9_000_000_000_i64), hex("fffffffde78ee600"));
        assert_eq!(encoded(&1.5_f32), hex("3fc00000"));
        assert_eq!(encoded(&-0.25_f64), hex("bfd0000000000000"));
        assert_eq!(encoded("héllo"), hex("68c3a96c6c6f"));
        assert_eq!(encoded(&vec![0x00_u8, 0xff, 0x10]), hex("00ff10"));
        let id = Uuid::parse_str("0190a8b2-7c3d-7e4f-8a1b-2c3d4e5f6071").unwrap();
        assert_eq!(encoded(&id), hex("0190a8b27c3d7e4f8a1b2c3d4e5f6071"));
        let ts = DateTime::parse_from_rfc3339("2026-12-12T10:20:30.123456Z")
            .unwrap()
            .to_utc();
        assert_eq!(encoded(&ts), hex("0003056bed3f59c0"));
        let pre = DateTime::parse_from_rfc3339("1999-12-31T23:59:59Z")
            .unwrap()
            .to_utc();
        assert_eq!(encoded(&pre), hex("fffffffffff0bdc0"));
        let iv = PgInterval {
            months: 14,
            days: 3,
            microseconds: 14_706_789_000,
        };
        assert_eq!(encoded(&iv), hex("000000036c97ca88000000030000000e"));
    }

    #[test]
    fn arrays_match_postgresql_send_format() {
        assert_eq!(
            encoded(&vec!["a".to_string(), "bc".to_string()]),
            hex("00000001000000000000001900000002000000010000000161000000026263")
        );
        assert_eq!(
            encoded(&vec![Some("a"), None]),
            hex("00000001000000010000001900000002000000010000000161ffffffff")
        );
        assert_eq!(
            encoded(&vec![1_i64, -2]),
            hex(
                "000000010000000000000014000000020000000100000008000000000000000100000008fffffffffffffffe"
            )
        );
        let id = Uuid::parse_str("0190a8b2-7c3d-7e4f-8a1b-2c3d4e5f6071").unwrap();
        assert_eq!(
            encoded(&[id][..]),
            hex("000000010000000000000b860000000100000001000000100190a8b27c3d7e4f8a1b2c3d4e5f6071")
        );
        assert_eq!(
            encoded(&vec![vec![1_u8], vec![]]),
            hex("0000000100000000000000110000000200000001000000010100000000")
        );
        assert_eq!(
            encoded(&vec![true, false]),
            hex("000000010000000000000010000000020000000100000001010000000100")
        );
    }

    #[test]
    fn values_decode_from_postgresql_send_format() {
        assert!(bool::decode(Some(&hex("01")), oid::BOOL).unwrap());
        assert_eq!(
            i64::decode(Some(&hex("fffffffde78ee600")), oid::INT8).unwrap(),
            -9_000_000_000
        );
        assert_eq!(
            String::decode(Some(&hex("68c3a96c6c6f")), oid::TEXT).unwrap(),
            "héllo"
        );
        assert_eq!(
            serde_json::Value::decode(Some(&hex("017b2261223a205b312c202278225d7d")), oid::JSONB)
                .unwrap(),
            serde_json::json!({"a": [1, "x"]})
        );
        assert_eq!(
            serde_json::Value::decode(Some(&hex("7b2261223a5b312c2278225d7d")), oid::JSON).unwrap(),
            serde_json::json!({"a": [1, "x"]})
        );
        let ts = DateTime::<Utc>::decode(Some(&hex("0003056bed3f59c0")), oid::TIMESTAMPTZ).unwrap();
        assert_eq!(ts.to_rfc3339(), "2026-12-12T10:20:30.123456+00:00");
        assert_eq!(
            PgInterval::decode(
                Some(&hex("000000036c97ca88000000030000000e")),
                oid::INTERVAL
            )
            .unwrap(),
            PgInterval {
                months: 14,
                days: 3,
                microseconds: 14_706_789_000
            }
        );
        assert_eq!(
            Vec::<Option<String>>::decode(
                Some(&hex(
                    "00000001000000010000001900000002000000010000000161ffffffff"
                )),
                oid::TEXT_ARRAY
            )
            .unwrap(),
            vec![Some("a".to_string()), None]
        );
        assert_eq!(
            Vec::<String>::decode(Some(&hex("000000000000000000000019")), oid::TEXT_ARRAY).unwrap(),
            Vec::<String>::new()
        );
        assert_eq!(
            Vec::<serde_json::Value>::decode(
                Some(&hex("000000010000000000000eda00000002000000010000000201310000000b017b226b223a202276227d")),
                oid::JSONB_ARRAY
            )
            .unwrap(),
            vec![serde_json::json!(1), serde_json::json!({"k": "v"})]
        );
        assert_eq!(
            Vec::<DateTime<Utc>>::decode(
                Some(&hex(
                    "0000000100000000000004a00000000100000001000000080003056bed3f59c0"
                )),
                oid::TIMESTAMPTZ_ARRAY
            )
            .unwrap(),
            vec![ts]
        );
    }

    #[test]
    fn null_needs_an_option_and_types_must_match() {
        assert_eq!(
            i64::decode(None, oid::INT8).unwrap_err().to_string(),
            "unexpected null; try decoding as an `Option`"
        );
        assert_eq!(Option::<i64>::decode(None, oid::INT8).unwrap(), None);
        assert!(String::decode(Some(b"x"), oid::INT4).is_err());
        assert_eq!(
            Option::<&str>::None.encode_by_ref(&mut Vec::new()).unwrap(),
            IsNull::Yes
        );
    }
}
