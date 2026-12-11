//! Foundation's `Date`, `Calendar`, `Locale`, and `TimeZone` value types.
//!
//! All four are resilient: clients pass them by address and see only their
//! metadata and value witnesses. A `Date` is one `Double`, seconds since 2001,
//! with `Double`'s witnesses. The others are each one pointer to an immutable
//! host block, with the value witnesses of `Builtin.RawPointer` (0 is
//! the extra inhabitant an `Optional` uses for nil). Setters store a pointer
//! to a new block, so copies keep their own values.
//!
//! - `Calendar`: the identifier, the time zone's offset from GMT in seconds
//!   (`i64::MIN` until set), and the `Locale` pointer (0 until set).
//! - `Locale`: the identifier as a C string.
//! - `TimeZone`: the offset from GMT in seconds.
//!
//! Dates follow the guest clock `NSDate` uses. A calendar without a time zone
//! works in GMT.

use std::cell::Cell;

use super::{Outcome, SwiftCall, SwiftData, SwiftHost, SwiftState};

thread_local! {
    /// The guest clock in nanoseconds, which the simulator sets before Swift calls.
    static GUEST_TIME_NS: Cell<u64> = const { Cell::new(0) };
}

/// Sets the guest clock `Date()` reads.
pub fn set_guest_time(ns: u64) {
    GUEST_TIME_NS.with(|time| time.set(ns));
}

const KIND_STRUCT: u64 = 0x200;
const KIND_ENUM: u64 = 0x201;
const VWT_SIZE: u64 = 64;
const VWT_STRIDE: u64 = 72;
const VWT_FLAGS: u64 = 80;

const DATE_INIT: &str = "_$s10Foundation4DateVACycfC";
const DATE_DISTANT_PAST: &str = "_$s10Foundation4DateV11distantPastACvgZ";
const DATE_DISTANT_FUTURE: &str = "_$s10Foundation4DateV14distantFutureACvgZ";
const DATE_INTERVAL_SINCE: &str = "_$s10Foundation4DateV17timeIntervalSinceySdACF";
const DATE_EQUALS: &str = "_$s10Foundation4DateV2eeoiySbAC_ACtFZ";
const DATE_LESS: &str = "_$s10Foundation4DateV1loiySbAC_ACtFZ";
const DATE_SINCE_1970: &str = "_$s10Foundation4DateV21timeIntervalSince1970Sdvg";
const DATE_SINCE_REFERENCE: &str = "_$s10Foundation4DateV30timeIntervalSinceReferenceDateSdvg";
const DATE_FROM_1970: &str = "_$s10Foundation4DateV21timeIntervalSince1970ACSd_tcfC";
const DATE_TO_NSDATE: &str = "_$s10Foundation4DateV19_bridgeToObjectiveCSo6NSDateCyF";
const DATE_FROM_NSDATE: &str =
    "_$s10Foundation4DateV36_unconditionallyBridgeFromObjectiveCyACSo6NSDateCSgFZ";
const DATE_EQUATABLE_WITNESS: &str = "_ycode$s10Foundation4DateVSQAASQ2eeoiySbx_xtFZTW";

const CALENDAR_ACCESSOR: &str = "_$s10Foundation8CalendarVMa";
const IDENTIFIER_ACCESSOR: &str = "_$s10Foundation8CalendarV10IdentifierOMa";
const CALENDAR_INIT: &str = "_$s10Foundation8CalendarV10identifierA2C10IdentifierOh_tcfC";
const CALENDAR_SET_LOCALE: &str = "_$s10Foundation8CalendarV6localeAA6LocaleVSgvs";
const CALENDAR_SET_TIME_ZONE: &str = "_$s10Foundation8CalendarV8timeZoneAA04TimeD0Vvs";
const CALENDAR_START_OF_DAY: &str = "_$s10Foundation8CalendarV10startOfDay3forAA4DateVAG_tF";
const LOCALE_ACCESSOR: &str = "_$s10Foundation6LocaleVMa";
const LOCALE_INIT: &str = "_$s10Foundation6LocaleV10identifierACSS_tcfC";
const TIME_ZONE_ACCESSOR: &str = "_$s10Foundation8TimeZoneVMa";
const TIME_ZONE_INIT: &str = "_$s10Foundation8TimeZoneV14secondsFromGMTACSgSi_tcfC";

/// `Calendar.Identifier`'s value witnesses: a 4-byte case number in 8 bytes.
const IDENTIFIER_WITNESSES: [&str; 11] = [
    "_ycode$s10Foundation8CalendarV10IdentifierOWV.initializeBufferWithCopyOfBuffer",
    "_ycode$s10Foundation8CalendarV10IdentifierOWV.destroy",
    "_ycode$s10Foundation8CalendarV10IdentifierOWV.initializeWithCopy",
    "_ycode$s10Foundation8CalendarV10IdentifierOWV.assignWithCopy",
    "_ycode$s10Foundation8CalendarV10IdentifierOWV.initializeWithTake",
    "_ycode$s10Foundation8CalendarV10IdentifierOWV.assignWithTake",
    "_ycode$s10Foundation8CalendarV10IdentifierOWV.getEnumTagSinglePayload",
    "_ycode$s10Foundation8CalendarV10IdentifierOWV.storeEnumTagSinglePayload",
    "_ycode$s10Foundation8CalendarV10IdentifierOWV.getEnumTag",
    "_ycode$s10Foundation8CalendarV10IdentifierOWV.destructiveProjectEnumData",
    "_ycode$s10Foundation8CalendarV10IdentifierOWV.destructiveInjectEnumTag",
];

/// `Calendar.Identifier` cases, in declaration order.
const IDENTIFIERS: [(&str, &[u8]); 16] = [
    (
        "_$s10Foundation8CalendarV10IdentifierO9gregorianyA2EmFWC",
        b"gregorian",
    ),
    (
        "_$s10Foundation8CalendarV10IdentifierO8buddhistyA2EmFWC",
        b"buddhist",
    ),
    (
        "_$s10Foundation8CalendarV10IdentifierO7chineseyA2EmFWC",
        b"chinese",
    ),
    (
        "_$s10Foundation8CalendarV10IdentifierO6copticyA2EmFWC",
        b"coptic",
    ),
    (
        "_$s10Foundation8CalendarV10IdentifierO19ethiopicAmeteMihretyA2EmFWC",
        b"ethiopic",
    ),
    (
        "_$s10Foundation8CalendarV10IdentifierO17ethiopicAmeteAlemyA2EmFWC",
        b"ethiopic-amete-alem",
    ),
    (
        "_$s10Foundation8CalendarV10IdentifierO6hebrewyA2EmFWC",
        b"hebrew",
    ),
    (
        "_$s10Foundation8CalendarV10IdentifierO7iso8601yA2EmFWC",
        b"iso8601",
    ),
    (
        "_$s10Foundation8CalendarV10IdentifierO6indianyA2EmFWC",
        b"indian",
    ),
    (
        "_$s10Foundation8CalendarV10IdentifierO7islamicyA2EmFWC",
        b"islamic",
    ),
    (
        "_$s10Foundation8CalendarV10IdentifierO12islamicCivilyA2EmFWC",
        b"islamic-civil",
    ),
    (
        "_$s10Foundation8CalendarV10IdentifierO8japaneseyA2EmFWC",
        b"japanese",
    ),
    (
        "_$s10Foundation8CalendarV10IdentifierO7persianyA2EmFWC",
        b"persian",
    ),
    (
        "_$s10Foundation8CalendarV10IdentifierO15republicOfChinayA2EmFWC",
        b"roc",
    ),
    (
        "_$s10Foundation8CalendarV10IdentifierO14islamicTabularyA2EmFWC",
        b"islamic-tbla",
    ),
    (
        "_$s10Foundation8CalendarV10IdentifierO18islamicUmmAlQurayA2EmFWC",
        b"islamic-umalqura",
    ),
];

/// Seconds from 1970 to 2001-01-01, Foundation's reference date.
const REFERENCE_DATE_UNIX: f64 = 978_307_200.0;
/// `NSDate`'s guest clock starts at this Unix time.
const CLOCK_START_UNIX: f64 = crate::simulator_location::CLOCK_START_UNIX;
/// `Date.distantPast` (0001-01-01) and `distantFuture` (4001-01-01).
const DISTANT_PAST: f64 = -63_114_076_800.0;
const DISTANT_FUTURE: f64 = 63_113_904_000.0;

const CALENDAR_BYTES: usize = 24;
const NO_TIME_ZONE: i64 = i64::MIN;

#[derive(Default)]
pub struct State {
    calendar: u64,
    identifier: u64,
    locale: u64,
    time_zone: u64,
}

pub fn install(state: &mut SwiftState, data: &mut SwiftData) {
    let foundation = data.anonymous(16);
    let name = data.c_string(b"Foundation");
    data.set_relative(foundation + 8, name);
    let pointer_witnesses = data
        .existing("_$sBpWV")
        .expect("the runtime installs Builtin.RawPointer's witnesses first");

    let calendar = value_type(
        data,
        foundation,
        "_$s10Foundation8CalendarVMn",
        b"Calendar",
        CALENDAR_ACCESSOR,
        KIND_STRUCT,
        pointer_witnesses,
    );
    let locale = value_type(
        data,
        foundation,
        "_$s10Foundation6LocaleVMn",
        b"Locale",
        LOCALE_ACCESSOR,
        KIND_STRUCT,
        pointer_witnesses,
    );
    let time_zone = value_type(
        data,
        foundation,
        "_$s10Foundation8TimeZoneVMn",
        b"TimeZone",
        TIME_ZONE_ACCESSOR,
        KIND_STRUCT,
        pointer_witnesses,
    );

    let identifier_witnesses = data.anonymous(0x70);
    for (index, name) in IDENTIFIER_WITNESSES.iter().enumerate() {
        let stub = data.stub(name);
        // The enum witnesses follow the size, stride, flags, and extra
        // inhabitant count.
        let offset = if index < 8 { 8 * index } else { 88 + 8 * (index - 8) };
        data.set_u64(identifier_witnesses + offset as u64, stub);
    }
    data.set_u64(identifier_witnesses + VWT_SIZE, 8);
    data.set_u64(identifier_witnesses + VWT_STRIDE, 8);
    // Alignment 8, POD, with enum witnesses.
    data.set_u32(identifier_witnesses + VWT_FLAGS, 7 | 0x20_0000);
    let identifier = value_type(
        data,
        foundation,
        "_$s10Foundation8CalendarV10IdentifierOMn",
        b"Identifier",
        IDENTIFIER_ACCESSOR,
        KIND_ENUM,
        identifier_witnesses,
    );
    for (index, (symbol, _)) in IDENTIFIERS.iter().enumerate() {
        let case = data.symbol(symbol, 4);
        data.set_u32(case, index as u32);
    }

    // Date: Equatable.
    if let (Some(equatable), Some(date)) = (
        data.existing("_$sSQMp"),
        data.existing("_$s10Foundation4DateVMn"),
    ) {
        let table = data.anonymous(16);
        let witness = data.stub(DATE_EQUATABLE_WITNESS);
        data.set_u64(table + 8, witness);
        super::collections::conformance(
            data,
            "_$s10Foundation4DateVSQAAMc",
            equatable,
            date,
            table,
        );
    }
    for name in [
        DATE_INIT,
        DATE_DISTANT_PAST,
        DATE_DISTANT_FUTURE,
        DATE_INTERVAL_SINCE,
        DATE_EQUALS,
        DATE_LESS,
        DATE_SINCE_1970,
        DATE_SINCE_REFERENCE,
        DATE_FROM_1970,
        DATE_TO_NSDATE,
        DATE_FROM_NSDATE,
        CALENDAR_INIT,
        CALENDAR_SET_LOCALE,
        CALENDAR_SET_TIME_ZONE,
        CALENDAR_START_OF_DAY,
        LOCALE_INIT,
        TIME_ZONE_INIT,
    ] {
        data.stub(name);
    }
    state.calendar = State {
        calendar,
        identifier,
        locale,
        time_zone,
    };
}

fn value_type(
    data: &mut SwiftData,
    module: u64,
    symbol: &'static str,
    name: &[u8],
    accessor: &'static str,
    kind: u64,
    witnesses: u64,
) -> u64 {
    let descriptor = data.symbol(symbol, 28);
    data.set_u32(descriptor, if kind == KIND_ENUM { 0x52 } else { 0x51 });
    data.set_relative(descriptor + 4, module);
    let name = data.c_string(name);
    data.set_relative(descriptor + 8, name);
    let accessor = data.stub(accessor);
    data.set_relative(descriptor + 12, accessor);
    let full = data.anonymous(24);
    data.set_u64(full, witnesses);
    data.set_u64(full + 8, kind);
    data.set_u64(full + 16, descriptor);
    full + 8
}

fn read_date(call: &SwiftCall<'_>, address: u64) -> Result<f64, String> {
    call.host.read_u64(address).map(f64::from_bits)
}

fn write_date(call: &mut SwiftCall<'_>, address: u64, date: f64) -> Result<Outcome, String> {
    call.host.write_u64(address, date.to_bits())?;
    Ok(Outcome::Return)
}

fn return_double(call: &mut SwiftCall<'_>, value: f64) -> Result<Outcome, String> {
    call.v[0] = [0; 16];
    call.v[0][..8].copy_from_slice(&value.to_le_bytes());
    Ok(Outcome::Return)
}

fn reply(call: &mut SwiftCall<'_>, metadata: u64) -> Result<Outcome, String> {
    [call.x[0], call.x[1]] = [metadata, 0];
    Ok(Outcome::Return)
}

/// The guest's current `Date`, in seconds since 2001.
pub fn now() -> f64 {
    let ns = GUEST_TIME_NS.with(Cell::get);
    CLOCK_START_UNIX + ns as f64 / 1e9 - REFERENCE_DATE_UNIX
}

pub fn call(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    if let Some(index) = IDENTIFIER_WITNESSES
        .iter()
        .position(|name| *name == call.name)
    {
        return Some(identifier_witness(call, index));
    }
    let types = &state.calendar;
    Some(match call.name {
        // x8 the result.
        DATE_INIT => write_date(call, call.x[8], now()),
        DATE_DISTANT_PAST => write_date(call, call.x[8], DISTANT_PAST),
        DATE_DISTANT_FUTURE => write_date(call, call.x[8], DISTANT_FUTURE),
        // d0 the interval, x8 the result.
        DATE_FROM_1970 => {
            let seconds = f64::from_le_bytes(call.v[0][..8].try_into().unwrap());
            write_date(call, call.x[8], seconds - REFERENCE_DATE_UNIX)
        }
        // x20 self by address; returns a +1 NSDate.
        DATE_TO_NSDATE => (|| {
            let date = read_date(call, call.x[20])?;
            call.x[0] = call.host.make_nsdate(date + REFERENCE_DATE_UNIX)?;
            Ok(Outcome::Return)
        })(),
        // x0 the NSDate, x8 the result.
        DATE_FROM_NSDATE => (|| {
            let unix = call
                .host
                .nsdate_unix(call.x[0])
                .ok_or_else(|| format!("Date bridging received {:#x}, which is not an NSDate.", call.x[0]))?;
            write_date(call, call.x[8], unix - REFERENCE_DATE_UNIX)
        })(),
        // x0 the other date, x20 self, both by address.
        DATE_INTERVAL_SINCE => (|| {
            let value = read_date(call, call.x[20])? - read_date(call, call.x[0])?;
            return_double(call, value)
        })(),
        // x0 and x1 the dates by address; the Equatable witness takes them
        // the same way.
        DATE_EQUALS | DATE_LESS | DATE_EQUATABLE_WITNESS => (|| {
            let (a, b) = (read_date(call, call.x[0])?, read_date(call, call.x[1])?);
            call.x[0] = u64::from(if call.name == DATE_LESS { a < b } else { a == b });
            Ok(Outcome::Return)
        })(),
        // x20 self by address.
        DATE_SINCE_1970 | DATE_SINCE_REFERENCE => (|| {
            let mut value = read_date(call, call.x[20])?;
            if call.name == DATE_SINCE_1970 {
                value += REFERENCE_DATE_UNIX;
            }
            return_double(call, value)
        })(),
        CALENDAR_ACCESSOR => reply(call, types.calendar),
        IDENTIFIER_ACCESSOR => reply(call, types.identifier),
        LOCALE_ACCESSOR => reply(call, types.locale),
        TIME_ZONE_ACCESSOR => reply(call, types.time_zone),
        // x0 the identifier by address, x8 the result.
        CALENDAR_INIT => (|| {
            let identifier = call.host.read_u64(call.x[0])? & 0xffff_ffff;
            let block = new_calendar(call.host, [identifier, NO_TIME_ZONE as u64, 0])?;
            call.host.write_u64(call.x[8], block)?;
            Ok(Outcome::Return)
        })(),
        // x0 the new value by address, x20 the calendar by address.
        CALENDAR_SET_LOCALE | CALENDAR_SET_TIME_ZONE => (|| {
            let old = call.host.read_u64(call.x[20])?;
            let mut fields = [
                call.host.read_u64(old)?,
                call.host.read_u64(old + 8)?,
                call.host.read_u64(old + 16)?,
            ];
            let value = call.host.read_u64(call.x[0])?;
            if call.name == CALENDAR_SET_LOCALE {
                fields[2] = value;
            } else {
                fields[1] = call.host.read_u64(value)?;
            }
            let block = new_calendar(call.host, fields)?;
            call.host.write_u64(call.x[20], block)?;
            Ok(Outcome::Return)
        })(),
        // x8 the result, x0 the date, x20 the calendar, all by address.
        CALENDAR_START_OF_DAY => (|| {
            let calendar = call.host.read_u64(call.x[20])?;
            let offset = call.host.read_u64(calendar + 8)? as i64;
            let offset = if offset == NO_TIME_ZONE {
                0.0
            } else {
                offset as f64
            };
            let local = read_date(call, call.x[0])? + REFERENCE_DATE_UNIX + offset;
            let start = (local / 86_400.0).floor() * 86_400.0 - offset - REFERENCE_DATE_UNIX;
            write_date(call, call.x[8], start)
        })(),
        // x0 and x1 the identifier, x8 the result.
        LOCALE_INIT => (|| {
            let mut identifier = super::abi::read_string(call.host, [call.x[0], call.x[1]])?;
            identifier.push(0);
            let block = call.host.alloc(identifier.len())?;
            call.host.write(block, &identifier)?;
            call.host.write_u64(call.x[8], block)?;
            Ok(Outcome::Return)
        })(),
        // x0 seconds, x8 the Optional result: nil beyond 18 hours.
        TIME_ZONE_INIT => (|| {
            let seconds = call.x[0] as i64;
            let zone = if seconds.abs() > 18 * 3600 {
                0
            } else {
                let block = call.host.alloc(8)?;
                call.host.write_u64(block, seconds as u64)?;
                block
            };
            call.host.write_u64(call.x[8], zone)?;
            Ok(Outcome::Return)
        })(),
        _ => return None,
    })
}

fn new_calendar(host: &mut dyn SwiftHost, fields: [u64; 3]) -> Result<u64, String> {
    let block = host.alloc(CALENDAR_BYTES)?;
    for (index, field) in fields.into_iter().enumerate() {
        host.write_u64(block + 8 * index as u64, field)?;
    }
    Ok(block)
}

/// `Calendar.Identifier`'s value witnesses.
fn identifier_witness(call: &mut SwiftCall<'_>, index: usize) -> Result<Outcome, String> {
    let host = &mut *call.host;
    let [a, b] = [call.x[0], call.x[1]];
    match index {
        0 | 2..=5 => {
            let value = host.read_u64(b)?;
            host.write_u64(a, value)?;
            call.x[0] = a;
        }
        1 | 9 => {}
        // No extra inhabitants: an Optional's tag byte follows the value.
        6 => call.x[0] = u64::from(host.read(a + 8, 1).ok_or("Unmapped Calendar.Identifier.")?[0]),
        7 => host.write(a + 8, &[b as u8])?,
        8 => call.x[0] = host.read_u64(a)? & 0xffff_ffff,
        10 => host.write_u64(a, b & 0xffff_ffff)?,
        _ => unreachable!(),
    }
    Ok(Outcome::Return)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distant_dates_match_nsdate() {
        assert_eq!(DISTANT_PAST + REFERENCE_DATE_UNIX, -62_135_769_600.0);
        assert_eq!(DISTANT_FUTURE + REFERENCE_DATE_UNIX, 64_092_211_200.0);
    }
}
