//! The TXT records other people publish: SPF, DKIM keys and DMARC policies.
#![no_main]

use libfuzzer_sys::fuzz_target;
use mail_auth::dkim::DomainKey;
use mail_auth::dmarc::DmarcRecord;
use mail_auth::dns::TxtRecordParser;
use mail_auth::spf::SpfRecord;

fuzz_target!(|record: &[u8]| {
    let _ = SpfRecord::parse(record);
    let _ = DomainKey::parse(record);
    let _ = DmarcRecord::parse(record);
});
