//! The few fields of an X.509 certificate this crate reports or hashes.
//!
//! Nothing here decides whether a certificate is to be trusted: rustls does that.

/// What a certificate says about itself (RFC 5280, section 4.1).
#[derive(Debug, PartialEq)]
pub(crate) struct Certificate<'a> {
  /// The first common name of the issuer.
  pub issuer: Option<String>,
  /// The first common name of the subject.
  pub subject: Option<String>,
  /// Seconds since the epoch.
  pub not_before: i64,
  /// Seconds since the epoch.
  pub not_after: i64,
  /// The whole `SubjectPublicKeyInfo` element, which is what key pins hash.
  pub public_key_info: &'a [u8],
}

const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;
const INTEGER: u8 = 0x02;
const OBJECT_IDENTIFIER: u8 = 0x06;
const UTC_TIME: u8 = 0x17;
const GENERALIZED_TIME: u8 = 0x18;
const VERSION: u8 = 0xA0;
/// `id-at-commonName`, 2.5.4.3.
const COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];

struct Element<'a> {
  tag: u8,
  content: &'a [u8],
  /// Tag and length included.
  whole: &'a [u8],
}

/// Reads one DER element after another off the front of a slice.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
  fn next(&mut self) -> Option<Element<'a>> {
    let (&[tag, first], rest) = self.0.split_first_chunk::<2>()?;
    let (length, rest) = if first < 0x80 {
      (usize::from(first), rest)
    } else {
      let (digits, rest) = rest.split_at_checked(usize::from(first & 0x7F))?;
      // DER has no indefinite length, and no certificate needs more than four digits.
      if !(1..=4).contains(&digits.len()) {
        return None;
      }
      let length = digits.iter().fold(0, |sum, digit| sum << 8 | usize::from(*digit));
      (length, rest)
    };
    let (content, rest) = rest.split_at_checked(length)?;
    let whole = &self.0[..self.0.len() - rest.len()];
    self.0 = rest;
    Some(Element { tag, content, whole })
  }

  fn expect(&mut self, tag: u8) -> Option<Element<'a>> {
    self.next().filter(|element| element.tag == tag)
  }

  fn enter(&mut self, tag: u8) -> Option<Self> {
    self.expect(tag).map(|element| Self(element.content))
  }
}

impl<'a> Certificate<'a> {
  /// `None` when `der` is not a certificate.
  pub(crate) fn parse(der: &'a [u8]) -> Option<Self> {
    let mut certificate = Reader(der).enter(SEQUENCE)?;
    let mut fields = certificate.enter(SEQUENCE)?;
    // The signature's algorithm and the signature.
    certificate.expect(SEQUENCE)?;
    certificate.next()?;

    if fields.0.first() == Some(&VERSION) {
      fields.next()?;
    }
    fields.expect(INTEGER)?;
    fields.expect(SEQUENCE)?;
    let issuer = common_name(fields.enter(SEQUENCE)?);
    let mut validity = fields.enter(SEQUENCE)?;
    let not_before = time(&validity.next()?)?;
    let not_after = time(&validity.next()?)?;
    let subject = common_name(fields.enter(SEQUENCE)?);
    let public_key_info = fields.expect(SEQUENCE)?.whole;
    Some(Self {
      issuer,
      subject,
      not_before,
      not_after,
      public_key_info,
    })
  }
}

fn common_name(mut name: Reader<'_>) -> Option<String> {
  while let Some(mut attributes) = name.enter(SET) {
    while let Some(mut attribute) = attributes.enter(SEQUENCE) {
      if attribute.expect(OBJECT_IDENTIFIER)?.content == COMMON_NAME {
        return text(&attribute.next()?);
      }
    }
  }
  None
}

fn text(element: &Element<'_>) -> Option<String> {
  match element.tag {
    // UTF8String, PrintableString, IA5String.
    0x0C | 0x13 | 0x16 => String::from_utf8(element.content.to_vec()).ok(),
    // BMPString.
    0x1E => {
      let units = element
        .content
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_be_bytes(*pair));
      char::decode_utf16(units).collect::<Result<_, _>>().ok()
    },
    _ => None,
  }
}

/// `YYMMDDHHMMSSZ` or `YYYYMMDDHHMMSSZ`, the only two forms RFC 5280 allows.
fn time(element: &Element<'_>) -> Option<i64> {
  let digits = element.content.strip_suffix(b"Z")?;
  if !digits.iter().all(u8::is_ascii_digit) {
    return None;
  }
  let number = |digits: &[u8]| digits.iter().fold(0, |sum, digit| sum * 10 + i64::from(digit - b'0'));
  let (year, rest) = match (element.tag, digits.len()) {
    (UTC_TIME, 12) => {
      let year = number(&digits[..2]);
      (if year < 50 { 2000 + year } else { 1900 + year }, &digits[2..])
    },
    (GENERALIZED_TIME, 14) => (number(&digits[..4]), &digits[4..]),
    _ => return None,
  };
  let [month, day, hour, minute, second] = [0, 2, 4, 6, 8].map(|at| number(&rest[at..at + 2]));
  if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
    return None;
  }
  Some(((days_since_epoch(year, month, day) * 24 + hour) * 60 + minute) * 60 + second)
}

/// Howard Hinnant's `days_from_civil`: years counted from March, so the leap day comes last.
fn days_since_epoch(year: i64, month: i64, day: i64) -> i64 {
  let year = if month <= 2 { year - 1 } else { year };
  let era = year.div_euclid(400);
  let year_of_era = year.rem_euclid(400);
  let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
  era * 146_097 + year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year - 719_468
}

#[cfg(test)]
mod tests {
  use super::*;

  fn sample() -> Vec<u8> {
    crate::options::tls::extract_pem_certificates(crate::options::tls::tests::TEST_CERT_PEM)
      .expect("a PEM block")
      .remove(0)
  }

  #[test]
  fn reads_what_openssl_reads() {
    let der = sample();
    let certificate = Certificate::parse(&der).expect("a certificate");
    assert_eq!(certificate.subject.as_deref(), Some("ferridriver-test.local"));
    assert_eq!(certificate.issuer.as_deref(), Some("ferridriver-test.local"));
    // `openssl x509 -noout -dates`: Dec 6 20:55:20 2026 and Dec 3 20:55:20 2036 GMT.
    assert_eq!(
      (certificate.not_before, certificate.not_after),
      (1_796_590_520, 2_111_950_520)
    );
  }

  #[test]
  fn times_take_both_forms_and_refuse_the_rest() {
    let read = |tag, content: &[u8]| {
      time(&Element {
        tag,
        content,
        whole: content,
      })
    };
    assert_eq!(read(UTC_TIME, b"700101000000Z"), Some(0));
    assert_eq!(read(UTC_TIME, b"491231235959Z"), Some(2_524_607_999));
    assert_eq!(read(UTC_TIME, b"500101000000Z"), Some(-631_152_000));
    assert_eq!(read(GENERALIZED_TIME, b"20000229120000Z"), Some(951_825_600));
    assert_eq!(read(GENERALIZED_TIME, b"99991231235959Z"), Some(253_402_300_799));
    for refused in [
      &b"20001301000000Z"[..],
      b"20000101000000",
      b"2000010100000xZ",
      b"Z",
      b"",
    ] {
      assert_eq!(read(GENERALIZED_TIME, refused), None);
    }
  }

  /// Servers send whatever they like.
  #[test]
  fn damaged_certificates_are_refused_or_read_but_never_panic() {
    let der = sample();
    for end in 0..der.len() {
      assert_eq!(Certificate::parse(&der[..end]), None, "{end} bytes");
    }
    for at in 0..der.len() {
      for value in [0x00, 0x7F, 0x80, 0x84, 0xFF] {
        let mut damaged = der.clone();
        damaged[at] = value;
        let _ = Certificate::parse(&damaged);
      }
    }
  }
}
