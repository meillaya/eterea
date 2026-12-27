//! Opt-in metadata repair from X's embed backend.
//!
//! The reader can only show what an export carried. A text-only bookmarks CSV
//! has no media or quote data, so those posts stay text until a richer source
//! supplies it. This module fetches the public tweet payload that X's embedded
//! tweet widget itself uses (`cdn.syndication.twimg.com/tweet-result`), which
//! needs no account, cookie or bearer token. It is deliberately **not** the
//! official API and X may change it at any time; callers must keep it opt-in,
//! paced, and treat every failure as ordinary missing data.
//!
//! The module only fetches and parses JSON. It never downloads media bytes and
//! never writes to SQLite; mapping the payload onto the archive and merging it
//! is the application's job.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::error::MediaError;
use crate::http::map_transport_error;
use crate::{HTTP_TIMEOUT, USER_AGENT};

/// Base URL of the public embed payload endpoint.
const SYNDICATION_BASE: &str = "https://cdn.syndication.twimg.com/tweet-result";

/// `Origin` the embed page sends; the endpoint rejects requests without it.
const EMBED_ORIGIN: &str = "https://platform.twitter.com";

/// Hard cap on one embed payload. A normal tweet is a few KiB; quote chains a
/// few tens of KiB.
pub const MAX_SYNDICATION_BYTES: usize = 2 * 1024 * 1024;

/// One media attachment in an embed payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyndicatedMedia {
    /// Attachment kind (`photo`, `video`, `animated_gif`).
    pub kind: SyndicatedMediaKind,
    /// Image URL, or the video/GIF poster image.
    pub url: String,
    /// Pixel width from `original_info`, when the payload carries it.
    pub width: Option<i64>,
    /// Pixel height from `original_info`, when the payload carries it.
    pub height: Option<i64>,
    /// Video/GIF duration in milliseconds.
    pub duration_ms: Option<i64>,
    /// Alt text, when the payload carries it.
    pub alt_text: Option<String>,
    /// Video variants (progressive MP4 and HLS), empty for photos.
    pub variants: Vec<SyndicatedVariant>,
}

/// Kind of an embed media attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyndicatedMediaKind {
    /// Still image.
    Photo,
    /// Video.
    Video,
    /// Animated GIF.
    AnimatedGif,
}

/// One video variant as the embed payload reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyndicatedVariant {
    /// `content_type` (`video/mp4`, `application/x-mpegURL`, ...).
    pub content_type: Option<String>,
    /// Declared bit rate, when present.
    pub bitrate: Option<u64>,
    /// Variant URL.
    pub url: String,
}

/// Author of an embed payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyndicatedAuthor {
    /// Stable numeric user id (`id_str`).
    pub id: String,
    /// Screen name, without a leading `@`.
    pub handle: String,
    /// Display name.
    pub name: String,
    /// Current profile image URL.
    pub avatar_url: Option<String>,
}

/// One URL entity in the post text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyndicatedLink {
    /// Shortened URL as it appears in the text (`t.co`).
    pub url: String,
    /// Resolved destination.
    pub expanded_url: Option<String>,
    /// Human-readable form.
    pub display_url: Option<String>,
}

/// A post quoted by the fetched post.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyndicatedQuote {
    /// Numeric post id.
    pub id: String,
    /// Quoted text.
    pub text: String,
    /// RFC 3339 creation time.
    pub created_at: Option<String>,
    /// Quoted author.
    pub author: SyndicatedAuthor,
    /// Quoted media.
    pub media: Vec<SyndicatedMedia>,
}

/// One parsed embed payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyndicatedTweet {
    /// Numeric post id.
    pub id: String,
    /// Post text.
    pub text: String,
    /// Extended note-tweet text for long posts, when present.
    pub note_text: Option<String>,
    /// RFC 3339 creation time.
    pub created_at: Option<String>,
    /// Post author.
    pub author: SyndicatedAuthor,
    /// Attached media.
    pub media: Vec<SyndicatedMedia>,
    /// Quoted post, when this post quotes one.
    pub quoted: Option<SyndicatedQuote>,
    /// URL entities from the post text.
    pub links: Vec<SyndicatedLink>,
    /// Hashtags from the post text (without `#`).
    pub hashtags: Vec<String>,
}

/// Whether the payload says the post is gone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyndicationOutcome {
    /// The post exists and was parsed.
    Tweet(Box<SyndicatedTweet>),
    /// Deleted, protected or otherwise unavailable (`TweetTombstone`).
    Unavailable,
}

/// Fetch the public embed payload for one post.
///
/// `tweet_id` must be the decimal id. The endpoint is not the official API;
/// callers should treat it as best-effort and keep it opt-in.
pub struct SyndicationClient {
    agent: ureq::Agent,
    base_url: String,
}

impl SyndicationClient {
    /// Build the client with the crate's stable UA and timeout.
    pub fn new() -> Result<Self, MediaError> {
        Self::with_base(SYNDICATION_BASE, true)
    }

    fn with_base(base_url: &str, https_only: bool) -> Result<Self, MediaError> {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(HTTP_TIMEOUT))
            .https_only(https_only)
            .max_redirects(0)
            // Explicit policy shared with the media client: environment proxy
            // variables are not consulted.
            .proxy(None)
            .user_agent(USER_AGENT)
            .build();
        Ok(Self {
            agent: ureq::Agent::new_with_config(config),
            base_url: base_url.to_string(),
        })
    }

    /// Fetch and parse the payload. `cancel` is checked before the request and
    /// after the body is read; a tombstone is reported as
    /// [`SyndicationOutcome::Unavailable`] rather than a transport error.
    pub fn fetch(
        &self,
        tweet_id: &str,
        cancel: &AtomicBool,
    ) -> Result<SyndicationOutcome, MediaError> {
        let url = endpoint_url_with_base(&self.base_url, tweet_id)?;
        if cancel.load(Ordering::Relaxed) {
            return Err(MediaError::Cancelled);
        }
        let mut response = match self.agent.get(&url).header("Origin", EMBED_ORIGIN).call() {
            Ok(response) => response,
            Err(error) => return Err(map_transport_error(error)),
        };
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(MediaError::HttpStatus(status));
        }
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_SYNDICATION_BYTES as u64)
            .read_to_string()
            .map_err(|_| MediaError::Connection)?;
        if cancel.load(Ordering::Relaxed) {
            return Err(MediaError::Cancelled);
        }
        parse_tweet_payload(&body)
    }
}

/// Build the request URL for one post id.
pub fn endpoint_url(tweet_id: &str) -> Result<String, MediaError> {
    endpoint_url_with_base(SYNDICATION_BASE, tweet_id)
}

fn endpoint_url_with_base(base: &str, tweet_id: &str) -> Result<String, MediaError> {
    let token = embed_token(tweet_id).ok_or(MediaError::InvalidConfig)?;
    let mut url = format!("{base}?id={tweet_id}&token={token}&lang=en");
    for (name, value) in signature_params(tweet_id) {
        url.push('&');
        url.push_str(&name);
        url.push('=');
        url.push_str(&value);
    }
    Ok(url)
}

/// Extract the decimal post id from an `x.com`/`twitter.com` status URL.
///
/// The host is part of the match: any other host with a `/status/<digits>`
/// path (for example `https://example.com/status/123456`) is rejected so a
/// repair pass never merges an unrelated row with an X payload. `x.com`,
/// `twitter.com`, their `www.`/`mobile.`/`m.` variants and upper-case hosts
/// are accepted.
pub fn tweet_id_from_url(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let host = authority.split(':').next().unwrap_or(authority);
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if !matches!(
        host.as_str(),
        "x.com"
            | "www.x.com"
            | "mobile.x.com"
            | "m.x.com"
            | "twitter.com"
            | "www.twitter.com"
            | "mobile.twitter.com"
            | "m.twitter.com"
    ) {
        return None;
    }
    let path = &rest[authority_end..];
    let (_, after) = path.split_once("/status/")?;
    let digits: String = after.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    if !(5..=25).contains(&digits.len()) {
        return None;
    }
    // A status id must end at a path/query delimiter or the end of the URL,
    // not continue into another token.
    let remainder = after.get(digits.len()..)?;
    if remainder
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return None;
    }
    Some(digits)
}

/// The `token` query parameter X's embed widget sends for a post id.
///
/// This mirrors the published JS expression
/// `((Number(id) / 1e15) * Math.PI).toString(36).replace(/(0+|\.)/g, "")`.
/// `Number.prototype.toString(36)` emits the shortest base-36 string that
/// round-trips to the same double (not a fixed number of fractional digits),
/// which is the conversion yt-dlp also had to reproduce for this endpoint.
pub fn embed_token(tweet_id: &str) -> Option<String> {
    let id: u64 = tweet_id.parse().ok()?;
    let value = (id as f64 / 1e15) * std::f64::consts::PI;
    let text = js_number_to_string(value, 36);
    Some(text.chars().filter(|ch| *ch != '0' && *ch != '.').collect())
}

/// Extra id-derived query parameters X's embed widget now sends.
///
/// Port of react-tweet's `getSignature(id)` (vercel/react-tweet PR #229). The
/// endpoint rejects requests without these parameters.
fn signature_params(tweet_id: &str) -> Vec<(String, String)> {
    let id_number: f64 = tweet_id.parse().unwrap_or(0.0);
    let mut rng = SignatureRng::new(tweet_id);
    let mut params = Vec::new();
    let mut i = 0_u32;
    while f64::from(i) < signature_range(&mut rng, 4.0, 10.0) {
        let name = random_param_name(&mut rng);
        let byte = (rng.next_f64() * 256.0).floor();
        let product_text = js_number_to_string(id_number * byte, 10);
        let take = signature_range(&mut rng, 7.0, 15.0).trunc() as usize;
        let sliced = slice_last(&product_text, take);
        let before_e = sliced.split('e').next().unwrap_or_default();
        let digits = if before_e.is_empty() {
            "-1".to_string()
        } else {
            before_e.to_string()
        };
        let reversed: String = digits.chars().rev().filter(|ch| *ch != '0').collect();
        let value = js_parse_number(&reversed) * std::f64::consts::PI;
        let formatted = js_number_to_string(value, 36).replace('.', "8");
        params.push((name, formatted));
        i += 1;
    }
    params
}

fn random_param_name(rng: &mut SignatureRng) -> String {
    let text = js_number_to_string(rng.next_f64(), 36);
    text.chars().skip(2).take(6).collect()
}

fn slice_last(text: &str, count: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let start = chars.len().saturating_sub(count);
    chars[start..].iter().collect()
}

fn js_parse_number(text: &str) -> f64 {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return 0.0;
    }
    trimmed.parse::<f64>().unwrap_or(f64::NAN)
}

/// Seeded xorshift-like generator from react-tweet's `getSignature`.
struct SignatureRng {
    seed: i32,
}

impl SignatureRng {
    fn new(tweet_id: &str) -> Self {
        let mut seed = 9_i32;
        for byte in tweet_id.bytes() {
            seed = (seed ^ i32::from(byte)).wrapping_mul(387_420_489);
        }
        seed ^= (seed as u32 >> 9) as i32;
        Self { seed }
    }

    fn next_f64(&mut self) -> f64 {
        self.seed = self.seed.wrapping_add(0x6d2b_79f5_u32 as i32);
        let mut h = self.seed;
        h = (h ^ ((h as u32 >> 15) as i32)).wrapping_mul(h | 1);
        h ^= h.wrapping_add((h ^ ((h as u32 >> 7) as i32)).wrapping_mul(h | 61));
        let out = (h ^ ((h as u32 >> 14) as i32)) as u32;
        f64::from(out) / 4_294_967_296.0
    }
}

fn signature_range(rng: &mut SignatureRng, lo: f64, hi: f64) -> f64 {
    let byte = (rng.next_f64() * 256.0).floor();
    let value = (byte * (hi - lo)) / 255.0 + lo;
    format!("{value:.2}").parse::<f64>().unwrap_or(value)
}

/// Format a non-negative finite double the way JavaScript's
/// `Number.prototype.toString(radix)` does: the shortest digit string that
/// round-trips to the same double.
fn js_number_to_string(value: f64, radix: u32) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    if value.is_infinite() {
        return if value < 0.0 {
            "-Infinity".to_string()
        } else {
            "Infinity".to_string()
        };
    }
    let negative = value < 0.0;
    let value = value.abs();
    let (mantissa, exponent) = decompose_positive(value);
    let s = base_exponent(value, mantissa, exponent, radix);
    let mut found = None;
    for k in 1..=24_usize {
        let q = k as i32 - s;
        let n = round_scaled(value, mantissa, exponent, radix, q);
        let min = pow_u128(radix, k - 1);
        let max = min.checked_mul(u128::from(radix));
        if let Some(max) = max {
            if n >= min && n < max && candidate_roundtrips(value, n, radix, q) {
                found = Some((k, n));
                break;
            }
        }
    }
    let (k, n) = found.unwrap_or({
        // Every finite double has a shorter round-tripping representation than
        // 24 digits; this is unreachable unless the helpers above are wrong.
        (1, 0)
    });
    let digits = digits_in_base(n, radix, k);
    let mut text = format_digits(&digits, s, radix);
    if negative {
        text.insert(0, '-');
    }
    text
}

fn decompose_positive(value: f64) -> (u64, i32) {
    let bits = value.to_bits();
    let exp = ((bits >> 52) & 0x7ff) as i32;
    let frac = bits & ((1 << 52) - 1);
    if exp == 0 {
        (frac, -1074)
    } else {
        (frac | (1 << 52), exp - 1075)
    }
}

fn base_exponent(value: f64, mantissa: u64, exponent: i32, radix: u32) -> i32 {
    let estimate = (value.ln() / f64::from(radix).ln()).floor() as i32 + 1;
    let mut s = estimate;
    while cmp_dyadic_pow(
        &Big::from_u64(mantissa),
        exponent,
        &Big::from_u64(1),
        radix,
        s - 1,
    ) == std::cmp::Ordering::Less
    {
        s -= 1;
    }
    while cmp_dyadic_pow(
        &Big::from_u64(mantissa),
        exponent,
        &Big::from_u64(1),
        radix,
        s,
    ) != std::cmp::Ordering::Less
    {
        s += 1;
    }
    s
}

/// Round `value * radix^q` to the nearest integer (ties toward the larger
/// integer), matching the digit-selection rule of `Number::toString`.
fn round_scaled(value: f64, mantissa: u64, exponent: i32, radix: u32, q: i32) -> u128 {
    // The float approximation is only used as a coarse hint. Walking one
    // integer at a time from it is catastrophically slow when its ULP is
    // larger than one (for example 10^23 has an ULP in the millions), so find
    // the floor exactly by binary search over the u128 range instead.
    let _ = value;
    let mut lo = 0_u128;
    let mut hi = u128::MAX;
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if cmp_scaled_to_int(mantissa, exponent, radix, q, mid) == std::cmp::Ordering::Less {
            hi = mid - 1;
        } else {
            lo = mid;
        }
    }
    let n = lo;
    let half = n.checked_mul(2).and_then(|twice| twice.checked_add(1));
    match half {
        Some(half)
            if cmp_scaled_to_int(mantissa, exponent + 1, radix, q, half)
                != std::cmp::Ordering::Less =>
        {
            n + 1
        }
        _ => n,
    }
}

/// Compare `value * radix^q` (where `value = mantissa * 2^exponent`) with the
/// non-negative integer `integer`.
fn cmp_scaled_to_int(
    mantissa: u64,
    exponent: i32,
    radix: u32,
    q: i32,
    integer: u128,
) -> std::cmp::Ordering {
    cmp_dyadic_pow(
        &Big::from_u64(mantissa),
        exponent,
        &Big::from_u128(integer),
        radix,
        -q,
    )
}

/// Whether `n * radix^q` rounds to `value` under IEEE-754 round-to-nearest,
/// ties-to-even.
fn candidate_roundtrips(value: f64, n: u128, radix: u32, q: i32) -> bool {
    let (lower_mantissa, lower_exponent) = midpoint(value, -1);
    let (upper_mantissa, upper_exponent) = midpoint(value, 1);
    let candidate = Big::from_u128(n);
    // Compare each midpoint with the candidate value.
    let cmp_lower = cmp_dyadic_pow(&lower_mantissa, lower_exponent, &candidate, radix, -q);
    let cmp_upper = cmp_dyadic_pow(&upper_mantissa, upper_exponent, &candidate, radix, -q);
    let even = value.to_bits() & 1 == 0;
    let above_lower = match cmp_lower {
        std::cmp::Ordering::Less => true,
        std::cmp::Ordering::Equal => even,
        std::cmp::Ordering::Greater => false,
    };
    let below_upper = match cmp_upper {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Equal => even,
        std::cmp::Ordering::Less => false,
    };
    above_lower && below_upper
}

/// Midpoint between `value` and its adjacent double as `mantissa * 2^exponent`.
fn midpoint(value: f64, direction: i64) -> (Big, i32) {
    let bits = value.to_bits();
    let neighbor = if direction < 0 { bits - 1 } else { bits + 1 };
    let other = f64::from_bits(neighbor);
    let (own_mantissa, own_exponent) = decompose_positive(value);
    let (other_mantissa, other_exponent) = decompose_positive(other);
    let common = own_exponent.min(other_exponent);
    let mut own = Big::from_u64(own_mantissa);
    own.shl((own_exponent - common) as usize);
    let mut neighbor_big = Big::from_u64(other_mantissa);
    neighbor_big.shl((other_exponent - common) as usize);
    own.add_assign(&neighbor_big);
    // (own + other) * 2^(common - 1)
    (own, common - 1)
}

fn pow_u128(base: u32, exponent: usize) -> u128 {
    let mut value = 1_u128;
    for _ in 0..exponent {
        value = value.saturating_mul(u128::from(base));
    }
    value
}

fn digits_in_base(mut value: u128, radix: u32, width: usize) -> String {
    let mut digits = vec![b'0'; width];
    let mut index = width;
    while index > 0 {
        index -= 1;
        let digit = (value % u128::from(radix)) as u32;
        digits[index] = char::from_digit(digit, radix).unwrap_or('?') as u8;
        value /= u128::from(radix);
    }
    String::from_utf8(digits).unwrap_or_default()
}

fn format_digits(digits: &str, s: i32, radix: u32) -> String {
    if radix == 10 {
        let k = digits.len() as i32;
        if k <= s && s <= 21 {
            let mut text = digits.to_string();
            text.extend(std::iter::repeat_n('0', (s - k) as usize));
            return text;
        }
        if 0 < s && s <= 21 {
            let split = s as usize;
            return format!("{}.{}", &digits[..split], &digits[split..]);
        }
        if -6 < s && s <= 0 {
            let mut text = String::from("0.");
            text.extend(std::iter::repeat_n('0', (-s) as usize));
            text.push_str(digits);
            return text;
        }
        let exponent = s - 1;
        let exponent_text = if exponent >= 0 {
            format!("e+{exponent}")
        } else {
            format!("e{exponent}")
        };
        if k == 1 {
            return format!("{digits}{exponent_text}");
        }
        return format!("{}.{}{exponent_text}", &digits[..1], &digits[1..]);
    }
    let k = digits.len() as i32;
    if s >= k {
        let mut text = digits.to_string();
        text.extend(std::iter::repeat_n('0', (s - k) as usize));
        return text;
    }
    if s > 0 {
        let split = s as usize;
        return format!("{}.{}", &digits[..split], &digits[split..]);
    }
    let mut text = String::from("0.");
    text.extend(std::iter::repeat_n('0', (-s) as usize));
    text.push_str(digits);
    text
}

/// Compare `lhs * 2^lhs_exponent` with `rhs * radix^rhs_power` exactly.
fn cmp_dyadic_pow(
    lhs: &Big,
    lhs_exponent: i32,
    rhs: &Big,
    radix: u32,
    rhs_power: i32,
) -> std::cmp::Ordering {
    if rhs_power >= 0 {
        let mut rhs_scaled = rhs.clone();
        rhs_scaled.mul_pow(radix, rhs_power as usize);
        if lhs_exponent >= 0 {
            let mut lhs_scaled = lhs.clone();
            lhs_scaled.shl(lhs_exponent as usize);
            lhs_scaled.cmp(&rhs_scaled)
        } else {
            let mut rhs_shifted = rhs_scaled;
            rhs_shifted.shl((-lhs_exponent) as usize);
            lhs.cmp(&rhs_shifted)
        }
    } else {
        let mut lhs_scaled = lhs.clone();
        lhs_scaled.mul_pow(radix, (-rhs_power) as usize);
        if lhs_exponent >= 0 {
            lhs_scaled.shl(lhs_exponent as usize);
            lhs_scaled.cmp(rhs)
        } else {
            let mut rhs_shifted = rhs.clone();
            rhs_shifted.shl((-lhs_exponent) as usize);
            lhs_scaled.cmp(&rhs_shifted)
        }
    }
}

/// Minimal arbitrary-precision unsigned integer for exact base conversion.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Big {
    limbs: Vec<u32>,
}

impl Big {
    fn from_u64(value: u64) -> Self {
        Self::from_u128(u128::from(value))
    }

    fn from_u128(mut value: u128) -> Self {
        let mut limbs = Vec::new();
        while value > 0 {
            limbs.push(value as u32);
            value >>= 32;
        }
        Self { limbs }
    }

    fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    fn mul_small(&mut self, factor: u32) {
        if factor == 0 || self.is_zero() {
            self.limbs.clear();
            return;
        }
        let mut carry = 0_u64;
        for limb in &mut self.limbs {
            let product = u64::from(*limb) * u64::from(factor) + carry;
            *limb = product as u32;
            carry = product >> 32;
        }
        while carry > 0 {
            self.limbs.push(carry as u32);
            carry >>= 32;
        }
    }

    fn mul_pow(&mut self, radix: u32, exponent: usize) {
        for _ in 0..exponent {
            self.mul_small(radix);
        }
    }

    fn shl(&mut self, bits: usize) {
        if self.is_zero() || bits == 0 {
            return;
        }
        let word_shift = bits / 32;
        let bit_shift = (bits % 32) as u32;
        if bit_shift > 0 {
            let mut carry = 0_u32;
            for limb in &mut self.limbs {
                let next_carry = *limb >> (32 - bit_shift);
                *limb = (*limb << bit_shift) | carry;
                carry = next_carry;
            }
            if carry != 0 {
                self.limbs.push(carry);
            }
        }
        if word_shift > 0 {
            let mut shifted = vec![0_u32; word_shift];
            shifted.extend_from_slice(&self.limbs);
            self.limbs = shifted;
        }
    }

    fn add_assign(&mut self, other: &Self) {
        let len = self.limbs.len().max(other.limbs.len());
        self.limbs.resize(len, 0);
        let mut carry = 0_u64;
        for index in 0..len {
            let rhs = other.limbs.get(index).copied().unwrap_or(0);
            let sum = u64::from(self.limbs[index]) + u64::from(rhs) + carry;
            self.limbs[index] = sum as u32;
            carry = sum >> 32;
        }
        if carry != 0 {
            self.limbs.push(carry as u32);
        }
    }

    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        if self.limbs.len() != other.limbs.len() {
            return self.limbs.len().cmp(&other.limbs.len());
        }
        for (lhs, rhs) in self.limbs.iter().rev().zip(other.limbs.iter().rev()) {
            match lhs.cmp(rhs) {
                Ordering::Equal => {}
                order => return order,
            }
        }
        Ordering::Equal
    }
}

/// Parse one embed payload body.
pub fn parse_tweet_payload(body: &str) -> Result<SyndicationOutcome, MediaError> {
    let root: serde_json::Value =
        serde_json::from_str(body).map_err(|_| MediaError::SyndicationResponse)?;
    let typename = root
        .get("__typename")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    if typename == "TweetTombstone" || root.get("tombstone").is_some() {
        return Ok(SyndicationOutcome::Unavailable);
    }
    if typename != "Tweet" {
        return Err(MediaError::SyndicationResponse);
    }
    let tweet = tweet_from_value(&root)?;
    Ok(SyndicationOutcome::Tweet(Box::new(tweet)))
}

fn tweet_from_value(root: &serde_json::Value) -> Result<SyndicatedTweet, MediaError> {
    let id = string_field(root, "id_str").ok_or(MediaError::SyndicationResponse)?;
    let text = string_field(root, "text").unwrap_or_default();
    let note_text = root
        .get("note_tweet")
        .and_then(|note| note.get("text"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let created_at = string_field(root, "created_at");
    let author = author_from_value(root.get("user"))?;
    let media = media_from_array(root);
    let quoted = root
        .get("quoted_tweet")
        .filter(|value| value.is_object())
        .map(quote_from_value)
        .transpose()?;
    let (links, hashtags) = entities_from_value(root.get("entities"));
    Ok(SyndicatedTweet {
        id,
        text,
        note_text,
        created_at,
        author,
        media,
        quoted,
        links,
        hashtags,
    })
}

fn quote_from_value(root: &serde_json::Value) -> Result<SyndicatedQuote, MediaError> {
    let id = string_field(root, "id_str").ok_or(MediaError::SyndicationResponse)?;
    let text = string_field(root, "text").unwrap_or_default();
    let created_at = string_field(root, "created_at");
    let author = author_from_value(root.get("user"))?;
    let media = media_from_array(root);
    Ok(SyndicatedQuote {
        id,
        text,
        created_at,
        author,
        media,
    })
}

fn author_from_value(value: Option<&serde_json::Value>) -> Result<SyndicatedAuthor, MediaError> {
    let user = value.ok_or(MediaError::SyndicationResponse)?;
    Ok(SyndicatedAuthor {
        id: string_field(user, "id_str").unwrap_or_default(),
        handle: string_field(user, "screen_name").unwrap_or_default(),
        name: string_field(user, "name").unwrap_or_default(),
        avatar_url: string_field(user, "profile_image_url_https"),
    })
}

fn media_from_array(root: &serde_json::Value) -> Vec<SyndicatedMedia> {
    let Some(items) = root
        .get("mediaDetails")
        .or_else(|| root.get("media"))
        .and_then(serde_json::Value::as_array)
    else {
        return Vec::new();
    };
    items.iter().filter_map(media_from_value).collect()
}

fn media_from_value(value: &serde_json::Value) -> Option<SyndicatedMedia> {
    let kind = match string_field(value, "type")?.as_str() {
        "photo" => SyndicatedMediaKind::Photo,
        "video" => SyndicatedMediaKind::Video,
        "animated_gif" => SyndicatedMediaKind::AnimatedGif,
        _ => return None,
    };
    let url = string_field(value, "media_url_https")?;
    let (width, height) = value
        .get("original_info")
        .map(|info| {
            (
                info.get("width").and_then(serde_json::Value::as_i64),
                info.get("height").and_then(serde_json::Value::as_i64),
            )
        })
        .unwrap_or((None, None));
    let video_info = value.get("video_info");
    let duration_ms = video_info
        .and_then(|info| info.get("duration_millis"))
        .and_then(serde_json::Value::as_i64);
    let variants = video_info
        .and_then(|info| info.get("variants"))
        .and_then(serde_json::Value::as_array)
        .map(|variants| {
            variants
                .iter()
                .filter_map(|variant| {
                    Some(SyndicatedVariant {
                        content_type: string_field(variant, "content_type"),
                        bitrate: variant.get("bitrate").and_then(serde_json::Value::as_u64),
                        url: string_field(variant, "url")?,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let alt_text = string_field(value, "ext_alt_text").or_else(|| {
        value
            .get("additional_media_info")
            .and_then(|info| info.get("description"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    });
    Some(SyndicatedMedia {
        kind,
        url,
        width,
        height,
        duration_ms,
        alt_text,
        variants,
    })
}

type Entities = (Vec<SyndicatedLink>, Vec<String>);

fn entities_from_value(value: Option<&serde_json::Value>) -> Entities {
    let Some(entities) = value else {
        return (Vec::new(), Vec::new());
    };
    let links = entities
        .get("urls")
        .and_then(serde_json::Value::as_array)
        .map(|urls| {
            urls.iter()
                .filter_map(|url| {
                    Some(SyndicatedLink {
                        url: string_field(url, "url")?,
                        expanded_url: string_field(url, "expanded_url"),
                        display_url: string_field(url, "display_url"),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let hashtags = entities
        .get("hashtags")
        .and_then(serde_json::Value::as_array)
        .map(|tags| {
            tags.iter()
                .filter_map(|tag| string_field(tag, "text"))
                .collect()
        })
        .unwrap_or_default();
    (links, hashtags)
}

fn string_field(value: &serde_json::Value, key: &str) -> Option<String> {
    value.get(key).and_then(|value| match value {
        serde_json::Value::String(text) if !text.is_empty() => Some(text.clone()),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn embed_token_matches_known_vectors() {
        assert_eq!(
            embed_token("2122399349695303865").as_deref(),
            Some("557pply4exy")
        );
        assert_eq!(
            embed_token("2122298644456198572").as_deref(),
            Some("557ebl5vp38")
        );
        assert_eq!(
            embed_token("484770841087840256").as_deref(),
            Some("16ayagg4vsu")
        );
        // Short synthetic ids are not a useful exact-conversion oracle for the
        // browser's floating-point formatter, but they must still produce a
        // token.
        assert!(embed_token("10000").is_some());
        assert!(embed_token("1").is_some());
        assert!(embed_token("not-a-number").is_none());
    }

    #[test]
    fn number_to_string_matches_javascript_shortest_conversion() {
        assert_eq!(js_number_to_string(0.5, 36), "0.i");
        assert_eq!(js_number_to_string(1.0 / 3.0, 36), "0.c");
        assert_eq!(js_number_to_string(12345.6789, 36), "9ix.ofuravwu");
        assert_eq!(js_number_to_string(1e21, 10), "1e+21");
        assert_eq!(
            js_number_to_string(0.9999999999999999, 10),
            "0.9999999999999999"
        );
    }

    #[test]
    fn signature_params_match_react_tweet() {
        assert_eq!(
            signature_params("2122399349695303865"),
            vec![
                ("nmktns".to_string(), "g9eu98yp9jg5".to_string()),
                ("ys0xoi".to_string(), "21n8i5fxrjxn".to_string()),
                ("vpa001".to_string(), "jt853fc0vul".to_string()),
                ("gxpvsp".to_string(), "8osqk8tas43i".to_string()),
                ("of7jek".to_string(), "c3a89icgtl8s".to_string()),
            ]
        );
        assert_eq!(
            signature_params("2122298644456198572"),
            vec![
                ("n6byb4".to_string(), "n988fu4u7w6r".to_string()),
                ("bpdl9l".to_string(), "2jlikt8wfc7w".to_string()),
                ("6chq59".to_string(), "dnk8lah6l03f".to_string()),
                ("a9tk1s".to_string(), "1fcxy8y39tg5".to_string()),
                ("c0znk1".to_string(), "uiu8xnd302l".to_string()),
                ("jslebm".to_string(), "184mr8vm8miza".to_string()),
            ]
        );
    }

    #[test]
    fn endpoint_url_carries_signature_params() {
        let url = endpoint_url("2122399349695303865").expect("url");
        assert!(url.starts_with("https://cdn.syndication.twimg.com/tweet-result?id=2122399349695303865&token=557pply4exy&lang=en&"));
        for param in [
            "nmktns=g9eu98yp9jg5",
            "ys0xoi=21n8i5fxrjxn",
            "vpa001=jt853fc0vul",
            "gxpvsp=8osqk8tas43i",
            "of7jek=c3a89icgtl8s",
        ] {
            assert!(url.contains(param), "url missing {param}: {url}");
        }
    }

    struct TestServer {
        base_url: String,
        request: thread::JoinHandle<String>,
    }

    fn serve_once(status: u16, body: &str) -> TestServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let address = listener.local_addr().expect("test server address");
        let body = body.to_string();
        let request = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept request");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("set timeout");
            let mut received = Vec::new();
            let mut buffer = [0_u8; 1024];
            loop {
                let read = stream.read(&mut buffer).expect("read request");
                if read == 0 {
                    break;
                }
                received.extend_from_slice(&buffer[..read]);
                if received.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
                if received.len() > 64 * 1024 {
                    break;
                }
            }
            let reason = if status == 200 { "OK" } else { "Forbidden" };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream
                .write_all(response.as_bytes())
                .expect("write response");
            stream.flush().ok();
            String::from_utf8_lossy(&received).into_owned()
        });
        TestServer {
            base_url: format!("http://{address}/tweet-result"),
            request,
        }
    }

    #[test]
    fn request_sends_signature_params_and_origin_header() {
        let body = r#"{"__typename":"Tweet","id_str":"2122399349695303865","text":"hi","user":{"id_str":"1","screen_name":"a","name":"A"}}"#;
        let server = serve_once(200, body);
        let client = SyndicationClient::with_base(&server.base_url, false).expect("client");
        let outcome = client
            .fetch("2122399349695303865", &AtomicBool::new(false))
            .expect("fetch");
        assert!(matches!(outcome, SyndicationOutcome::Tweet(_)));
        let request = server.request.join().expect("server thread");
        let first_line = request.lines().next().unwrap_or_default();
        assert!(first_line.contains("token=557pply4exy"), "{first_line}");
        for param in [
            "nmktns=g9eu98yp9jg5",
            "ys0xoi=21n8i5fxrjxn",
            "vpa001=jt853fc0vul",
            "gxpvsp=8osqk8tas43i",
            "of7jek=c3a89icgtl8s",
        ] {
            assert!(first_line.contains(param), "missing {param}: {first_line}");
        }
        let origin = request
            .lines()
            .find(|line| line.to_ascii_lowercase().starts_with("origin:"))
            .expect("origin header");
        assert_eq!(
            origin.split_once(':').expect("header colon").1.trim(),
            EMBED_ORIGIN
        );
    }

    #[test]
    fn forbidden_response_is_a_visible_http_error() {
        let server = serve_once(403, r#"{"error":"Forbidden."}"#);
        let client = SyndicationClient::with_base(&server.base_url, false).expect("client");
        let error = client
            .fetch("2122399349695303865", &AtomicBool::new(false))
            .expect_err("403 must not be reported as success");
        assert_eq!(error, MediaError::HttpStatus(403));
        server.request.join().expect("server thread");
    }

    #[test]
    #[ignore = "network: fetches one live embed payload"]
    fn live_embed_payload_fetches() {
        let client = SyndicationClient::new().expect("client");
        let outcome = client
            .fetch("2122399349695303865", &AtomicBool::new(false))
            .expect("live fetch");
        match outcome {
            SyndicationOutcome::Tweet(tweet) => {
                assert_eq!(tweet.id, "2122399349695303865");
            }
            SyndicationOutcome::Unavailable => panic!("expected the post to be available"),
        }
    }

    #[test]
    fn tweet_ids_parse_from_status_urls() {
        assert_eq!(
            tweet_id_from_url("https://x.com/ke_keroscene/status/2122399349695303865").as_deref(),
            Some("2122399349695303865")
        );
        assert_eq!(
            tweet_id_from_url("https://twitter.com/nnikks_/status/484770841087840256?ref=abc")
                .as_deref(),
            Some("484770841087840256")
        );
        assert!(tweet_id_from_url("https://x.com/a").is_none());
        assert!(tweet_id_from_url("https://x.com/a/status/").is_none());
    }

    #[test]
    fn tweet_ids_require_an_x_or_twitter_host() {
        for url in [
            "https://example.com/status/123456",
            "https://x.com.evil.example/status/123456",
            "https://evil.example/x.com/status/123456",
            "https://x.com@evil.example/status/123456",
            "https://notx.com/status/123456",
            "ftp://x.com/a/status/123456",
            "https://x.com/a/status/123456abc",
        ] {
            assert_eq!(tweet_id_from_url(url), None, "{url}");
        }
        for (url, expected) in [
            (
                "https://x.com/a/status/2122399349695303865",
                "2122399349695303865",
            ),
            ("https://www.x.com/a/status/123456", "123456"),
            (
                "https://mobile.twitter.com/a/status/123456?ref=abc",
                "123456",
            ),
            ("https://m.twitter.com/a/status/123456", "123456"),
            ("https://www.twitter.com/a/status/123456/photo/1", "123456"),
            ("HTTPS://X.COM/a/status/123456", "123456"),
        ] {
            assert_eq!(tweet_id_from_url(url).as_deref(), Some(expected), "{url}");
        }
    }

    #[test]
    fn syndication_client_ignores_environment_proxies() {
        let _process = crate::test_support::process_test_lock();
        let previous = std::env::var_os("ALL_PROXY");
        std::env::set_var("ALL_PROXY", "http://127.0.0.1:9");
        let client = SyndicationClient::with_base("https://example.invalid/tweet-result", true)
            .expect("client");
        assert!(client.agent.config().proxy().is_none());
        match previous {
            Some(value) => std::env::set_var("ALL_PROXY", value),
            None => std::env::remove_var("ALL_PROXY"),
        }
    }

    #[test]
    fn tombstone_is_reported_unavailable() {
        let body = r#"{"__typename":"TweetTombstone","tombstone":{"text":"gone"}}"#;
        assert_eq!(
            parse_tweet_payload(body).unwrap(),
            SyndicationOutcome::Unavailable
        );
    }

    #[test]
    fn non_tweet_payload_is_rejected() {
        assert_eq!(
            parse_tweet_payload(r#"{"ok":true}"#),
            Err(MediaError::SyndicationResponse)
        );
    }
}
