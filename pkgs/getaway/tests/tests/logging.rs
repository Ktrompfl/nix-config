use getaway::logging::journal_record;
use log::Level;

#[test]
fn journal_records_carry_the_syslog_priority_on_every_line() {
    assert_eq!(journal_record(Level::Error, "server", "boom"), "<3>server: boom\n");
    assert_eq!(journal_record(Level::Warn, "kms", "a\nb"), "<4>kms: a\n<4>kms: b\n");
    assert_eq!(journal_record(Level::Info, "x", "y"), "<6>x: y\n");
    assert_eq!(journal_record(Level::Trace, "x", "y"), "<7>x: y\n");
}

use getaway::logging::Filter;
use log::LevelFilter;

#[test]
fn filters_pick_the_longest_matching_target() {
    let filter = Filter::parse("warn,getaway=debug,getaway_wire=trace").unwrap();
    assert_eq!(filter.level("getaway_kms"), LevelFilter::Debug);
    assert_eq!(filter.level("getaway_wire::generated"), LevelFilter::Trace);
    assert_eq!(filter.level("libseat"), LevelFilter::Warn);
    assert!(Filter::parse("getaway=loud").is_err());
}
