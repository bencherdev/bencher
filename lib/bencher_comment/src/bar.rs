//! A result's change against its threshold's limits, drawn as a small SVG bar.
//!
//! The bar is an arrow from zero that points the way the number moved, over a track whose tinted
//! zones say what the limits make of it: green on the better side of zero, amber from zero to a
//! limit, and red past it. An upper limit alone means lower is better and a lower limit alone
//! means higher is better. With both limits neither side is better, so the track is amber between
//! them, and without a limit the bar is blue on dotted guides. A measure that says which direction
//! is better makes that side of zero green and the other amber, and a limit still makes the track
//! red past it.

use bencher_json::MeasureBetter;
use ordered_float::OrderedFloat;
use url::Url;

/// The path of the endpoint that draws a bar, under the API's URL.
pub const BAR_PATH: &str = "/v0/bar";
/// The version of the drawing in every bar's URL, so a new drawing never meets an old cache.
pub const BAR_VERSION: u8 = 1;
/// Every bar has one size, so its zero line sits in the same place on every row.
pub const BAR_WIDTH: u16 = 120;
pub const BAR_HEIGHT: u16 = 20;

/// A bar without a limit reaches as if its limit were this percent, with a guide there and at
/// half of it.
const NO_LIMIT_REACH: f64 = 10.0;
/// The end of the bar is this far past its largest limit, so a limit sits two thirds of the way
/// out and a change up to half again past it still shows its size.
const PAST_LIMIT: f64 = 1.5;
/// The zero line, the room from it to the end of the bar, and the length of the arrowhead.
const ZERO: f64 = 60.0;
const REACH: f64 = 58.0;
const HEAD: f64 = 6.0;
/// How far past the tick it crossed an alert's tip reaches, so its arrowhead and some of its bar
/// show red, and the length of an alert's stub when its change rounds to zero.
const CLEAR: f64 = HEAD + 2.0;
/// The light theme's colors, then the dark theme's, both GitHub's. The tick has one gray for both,
/// about 4.3:1 against either theme's page, so it shows whatever the reader's preference.
const STYLE: &str = ".zone{fill-opacity:.15}.better{fill:#1a7f37}.worse{fill:#9a6700}.alert{fill:#d1242f}.info{fill:#0969da}.zero,.guide{stroke:#59636e}.guide{stroke-dasharray:1 2}.tick{stroke:#717a85;stroke-width:2}@media (prefers-color-scheme:dark){.better{fill:#3fb950}.worse{fill:#d29922}.alert{fill:#f85149}.info{fill:#4493f8}.zero,.guide{stroke:#9198a1}}";

/// A change and the limits around it, each a percent change from the baseline, whether the
/// change has an alert, and which direction of the measure is better, when it says.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bar {
    change: f64,
    lower: Option<f64>,
    upper: Option<f64>,
    alert: bool,
    better: Option<MeasureBetter>,
}

impl Bar {
    /// A bar rounded so that equal pictures share one URL: each limit to 2 significant digits,
    /// and the change to the place of the finest of them, clamped at the end of the bar. The
    /// alert puts the change past its limit, and without one the change stays within its limits,
    /// so the drawing and the alert always agree. `None` for a number that is not finite.
    pub fn new(change: f64, lower: Option<f64>, upper: Option<f64>, alert: bool) -> Option<Self> {
        let finite = |limit: Option<f64>| limit.is_none_or(f64::is_finite);
        if !change.is_finite() || !finite(lower) || !finite(upper) {
            return None;
        }

        let lower = lower.map(significant);
        let upper = upper.map(significant);
        let reach = reach(lower, upper);
        let places = [Some(reach), lower, upper]
            .into_iter()
            .flatten()
            .filter(|n| *n != 0.0)
            .map(|n| 1 - exponent(n))
            .max()
            .unwrap_or_default();
        let step = 10.0f64.powi(-places);
        let end = reach * PAST_LIMIT;

        let mut rounded = round_to(change.clamp(-end, end), places);
        if alert {
            let past_upper = upper
                .filter(|upper| lower.is_none_or(|lower| change >= f64::midpoint(lower, *upper)));
            if let Some(limit) = past_upper {
                rounded = rounded.max(limit + step);
            } else if let Some(limit) = lower {
                rounded = rounded.min(limit - step);
            }
        } else {
            if let Some(limit) = upper {
                rounded = rounded.min(limit);
            }
            if let Some(limit) = lower {
                rounded = rounded.max(limit);
            }
        }

        Some(Self {
            change: round_to(rounded, places),
            lower,
            upper,
            alert,
            better: None,
        })
    }

    /// The bar of a measure that says which direction is better, which colors the sides of zero.
    #[must_use]
    pub fn toward(self, better: Option<MeasureBetter>) -> Self {
        Self { better, ..self }
    }

    /// The bar of a value and its limits around a baseline, each read as a percent change from
    /// it, so a value above the baseline is a rise even when the baseline is negative.
    /// `None` without a baseline to divide by.
    pub fn of(
        value: OrderedFloat<f64>,
        baseline: OrderedFloat<f64>,
        lower_limit: Option<OrderedFloat<f64>>,
        upper_limit: Option<OrderedFloat<f64>>,
        alert: bool,
    ) -> Option<Self> {
        if !baseline.is_normal() {
            return None;
        }
        let percent = |n: OrderedFloat<f64>| (n.0 - baseline.0) / baseline.0.abs() * 100.0;
        Self::new(
            percent(value),
            lower_limit.map(percent),
            upper_limit.map(percent),
            alert,
        )
    }

    /// The URL of the bar on the API at `api_url`, which holds only its numbers.
    pub fn url(&self, api_url: &Url) -> Url {
        let Self {
            change,
            lower,
            upper,
            alert,
            better,
        } = *self;
        let mut query = format!("v={BAR_VERSION}&c={change}");
        if let Some(lower) = lower {
            query.push_str(&format!("&l={lower}"));
        }
        if let Some(upper) = upper {
            query.push_str(&format!("&u={upper}"));
        }
        if let Some(better) = better {
            query.push_str(&format!("&d={}", better_key(better)));
        }
        if alert {
            query.push_str("&a=1");
        }
        let mut url = api_url.clone();
        url.set_path(&format!(
            "{api}{BAR_PATH}",
            api = api_url.path().trim_end_matches('/')
        ));
        url.set_query(Some(&query));
        url
    }

    /// The tinted zones, or the guides without a limit, a tick at each limit, and over them a bar
    /// from zero to the change that ends in an arrowhead, in the reader's light or dark theme.
    /// An alert's arrowhead always shows past the tick it crossed, even when its change is less
    /// than a pixel past it or rounds to zero, and it still points the way the change moved when
    /// the limit it crossed is on the wrong side of the baseline.
    pub fn svg(&self) -> String {
        let Self {
            change,
            lower,
            upper,
            alert,
            better,
        } = *self;
        let end = reach(lower, upper) * PAST_LIMIT;
        let width = f64::from(BAR_WIDTH);
        let x = |percent: f64| tenth((ZERO + percent / end * REACH).clamp(0.0, width));

        let mut svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{BAR_WIDTH}" height="{BAR_HEIGHT}" viewBox="0 0 {BAR_WIDTH} {BAR_HEIGHT}"><style>{STYLE}</style>"#
        );
        // Limits with no room between them leave no side of zero to color, so the track is drawn
        // as it is without a direction.
        let toward = better.filter(|_| {
            !lower
                .zip(upper)
                .is_some_and(|(lower, upper)| upper <= lower)
        });
        let zones = if let Some(better) = toward {
            Zone::toward(better, lower, upper)
        } else {
            Zone::of(lower, upper)
        };
        for (zone, left, right) in zones {
            let left = left.map_or(0.0, x);
            let right = right.map_or(width, x);
            if right > left {
                svg.push_str(&format!(
                    r#"<rect class="zone {class}" x="{left:.1}" y="0" width="{span:.1}" height="{BAR_HEIGHT}"/>"#,
                    class = zone.class(),
                    span = right - left,
                ));
            }
        }
        if lower.is_none() && upper.is_none() {
            for guide in [-1.0, -0.5, 0.5, 1.0] {
                let guide = x(guide * NO_LIMIT_REACH);
                svg.push_str(&format!(
                    r#"<line class="guide" x1="{guide:.1}" y1="0" x2="{guide:.1}" y2="{BAR_HEIGHT}"/>"#
                ));
            }
        }
        for limit in [lower, upper].into_iter().flatten() {
            let tick = x(limit);
            svg.push_str(&format!(
                r#"<line class="tick" x1="{tick:.1}" y1="0" x2="{tick:.1}" y2="{BAR_HEIGHT}"/>"#
            ));
        }
        svg.push_str(&format!(
            r#"<line class="zero" x1="{ZERO}" y1="0" x2="{ZERO}" y2="{BAR_HEIGHT}"/>"#
        ));
        let crossed = lower
            .filter(|lower| change < *lower)
            .map(|lower| (x(lower), -1.0))
            .or_else(|| {
                upper
                    .filter(|upper| change > *upper)
                    .map(|upper| (x(upper), 1.0))
            })
            .filter(|_| alert);
        if change != 0.0 || crossed.is_some() {
            let zone = if alert {
                Zone::Alert
            } else if let Some(better) = toward {
                Zone::side(change, better)
            } else {
                Zone::at(change, lower, upper)
            };
            let mut tip = x(change);
            if let Some((tick, side)) = crossed {
                if change == 0.0 {
                    tip = ZERO + side * CLEAR;
                }
                let past = tick + side * CLEAR;
                tip = if side > 0.0 {
                    tip.max(past)
                } else {
                    tip.min(past)
                }
                .clamp(0.0, width);
                if change != 0.0 && (tip - ZERO) * change.signum() < CLEAR {
                    tip = ZERO + change.signum() * CLEAR;
                }
            }
            let length = tip - ZERO;
            let base = tip - length.signum() * HEAD.min(length.abs());
            svg.push_str(&format!(
                r#"<path class="bar {class}" d="M{ZERO} 7H{base:.1}V3L{tip:.1} 10L{base:.1} 17V13H{ZERO}Z"/>"#,
                class = zone.class(),
            ));
        }
        svg.push_str("</svg>");
        svg
    }
}

/// A tinted zone of the track, and the color of a bar whose tip ends in it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Zone {
    Better,
    Worse,
    Alert,
    /// No limit, so no zone: the bar alone.
    Info,
}

impl Zone {
    /// The zones of the track from left to right, each with its edges as percents, `None` at an
    /// end of the track.
    fn of(lower: Option<f64>, upper: Option<f64>) -> Vec<(Self, Option<f64>, Option<f64>)> {
        match (lower, upper) {
            (None, None) => Vec::new(),
            (None, Some(upper)) => {
                let zero = upper.min(0.0);
                vec![
                    (Self::Better, None, Some(zero)),
                    (Self::Worse, Some(zero), Some(upper)),
                    (Self::Alert, Some(upper), None),
                ]
            },
            (Some(lower), None) => {
                let zero = lower.max(0.0);
                vec![
                    (Self::Alert, None, Some(lower)),
                    (Self::Worse, Some(lower), Some(zero)),
                    (Self::Better, Some(zero), None),
                ]
            },
            (Some(lower), Some(upper)) => {
                let upper = upper.max(lower);
                vec![
                    (Self::Alert, None, Some(lower)),
                    (Self::Worse, Some(lower), Some(upper)),
                    (Self::Alert, Some(upper), None),
                ]
            },
        }
    }

    /// The zones of the track of a measure that says which direction is better, from left to
    /// right as [`Zone::of`] gives them: red past each limit, and on either side of zero within
    /// the limits, green toward the better direction and amber away from it.
    fn toward(
        better: MeasureBetter,
        lower: Option<f64>,
        upper: Option<f64>,
    ) -> Vec<(Self, Option<f64>, Option<f64>)> {
        let mut edges = [lower, Some(0.0), upper]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        edges.sort_by(f64::total_cmp);
        edges.dedup();
        let lefts = std::iter::once(None).chain(edges.iter().copied().map(Some));
        let rights = edges.iter().copied().map(Some).chain(std::iter::once(None));
        let mut zones: Vec<(Self, Option<f64>, Option<f64>)> = Vec::new();
        for (left, right) in lefts.zip(rights) {
            let inside = match (left, right) {
                (Some(left), Some(right)) => f64::midpoint(left, right),
                (Some(left), None) => left + 1.0,
                (None, Some(right)) => right - 1.0,
                (None, None) => 0.0,
            };
            let past = lower.is_some_and(|lower| inside < lower)
                || upper.is_some_and(|upper| inside > upper);
            let zone = if past {
                Self::Alert
            } else {
                Self::side(inside, better)
            };
            if let Some(last) = zones.last_mut()
                && last.0 == zone
            {
                last.2 = right;
            } else {
                zones.push((zone, left, right));
            }
        }
        zones
    }

    /// The side of zero a change within its limits ends on, for a measure that says which
    /// direction is better.
    fn side(change: f64, better: MeasureBetter) -> Self {
        let better = match better {
            MeasureBetter::Lower => change < 0.0,
            MeasureBetter::Higher => change > 0.0,
        };
        if better { Self::Better } else { Self::Worse }
    }

    /// The zone a change within its limits ends in.
    fn at(change: f64, lower: Option<f64>, upper: Option<f64>) -> Self {
        let better = match (lower, upper) {
            (None, None) => return Self::Info,
            (None, Some(_)) => change < 0.0,
            (Some(_), None) => change > 0.0,
            (Some(_), Some(_)) => false,
        };
        if better { Self::Better } else { Self::Worse }
    }

    fn class(self) -> &'static str {
        match self {
            Self::Better => "better",
            Self::Worse => "worse",
            Self::Alert => "alert",
            Self::Info => "info",
        }
    }
}

/// The key of a direction in a bar's URL.
fn better_key(better: MeasureBetter) -> char {
    match better {
        MeasureBetter::Lower => 'l',
        MeasureBetter::Higher => 'h',
    }
}

/// The direction a key in a bar's URL names, if any.
pub fn better_from_key(key: &str) -> Option<MeasureBetter> {
    [MeasureBetter::Lower, MeasureBetter::Higher]
        .into_iter()
        .find(|better| key.len() == 1 && key.starts_with(better_key(*better)))
}

/// The largest limit, which sits at one place on every bar, or a fixed reach without one.
fn reach(lower: Option<f64>, upper: Option<f64>) -> f64 {
    let largest = [lower, upper]
        .into_iter()
        .flatten()
        .map(f64::abs)
        .fold(0.0, f64::max);
    if largest > 0.0 {
        largest
    } else {
        NO_LIMIT_REACH
    }
}

/// `n` to a tenth, the precision of the drawing, so that zones meet their ticks exactly.
fn tenth(n: f64) -> f64 {
    (n * 10.0).round() / 10.0
}

/// `n` to 2 significant digits.
fn significant(n: f64) -> f64 {
    round_to(n, 1 - exponent(n))
}

/// The power of ten of the leading digit of `n`.
fn exponent(n: f64) -> i32 {
    format!("{n:e}")
        .split_once('e')
        .and_then(|(_, exponent)| exponent.parse().ok())
        .unwrap_or_default()
}

/// `n` to `places` decimal places, or to tens and up for a negative `places`, and never `-0` so
/// that a change of zero has one URL. A place past the range of `f64` leaves `n` as it is.
fn round_to(n: f64, places: i32) -> f64 {
    let scale = 10.0f64.powi(places.abs());
    let rounded = if places >= 0 {
        (n * scale).round() / scale
    } else {
        (n / scale).round() * scale
    };
    let rounded = if rounded.is_finite() { rounded } else { n };
    if rounded == 0.0 { 0.0 } else { rounded }
}

#[cfg(test)]
mod tests {
    use bencher_json::MeasureBetter::{self, Higher, Lower};
    use ordered_float::OrderedFloat;
    use url::Url;

    use super::{BAR_HEIGHT, BAR_WIDTH, Bar, better_from_key};

    /// What a test reads back from a drawn bar.
    #[derive(Debug)]
    struct Drawn {
        /// Each zone's color class and its left and right edges, left to right.
        zones: Vec<(String, f64, f64)>,
        /// The dotted guides of a bar without a limit.
        guides: Vec<f64>,
        zero: f64,
        /// The bar's color class, the tip of its arrowhead, and the base of its arrowhead.
        bar: Option<(String, f64, f64)>,
        ticks: Vec<f64>,
    }

    impl Drawn {
        /// The bar, which takes the color of the zone its tip ends in: the zone just inside the
        /// tip, for a tip that stops on a limit.
        fn bar(&self) -> (String, f64, f64) {
            let (class, tip, base) = self.bar.clone().unwrap_or_else(|| panic!("{self:?}"));
            if !self.zones.is_empty() {
                let inside = tip - (tip - base).signum() * 0.05;
                assert_eq!(class, self.zone_at(inside), "{self:?}");
            }
            (class, tip, base)
        }

        fn zone_at(&self, x: f64) -> &str {
            self.zones
                .iter()
                .find(|(_, left, right)| *left < x && x < *right)
                .map_or_else(
                    || panic!("no zone at {x}: {self:?}"),
                    |(class, _, _)| class.as_str(),
                )
        }

        /// The zones' classes, after checking that they cover the track from edge to edge and
        /// meet at `edges`.
        fn zones(&self, edges: &[f64]) -> Vec<&str> {
            let mut left = 0.0;
            for ((_, from, to), edge) in self
                .zones
                .iter()
                .zip(edges.iter().chain([&f64::from(BAR_WIDTH)]))
            {
                assert!((from - left).abs() < 0.05, "{self:?}");
                assert!((to - edge).abs() < 0.05, "{edge}: {self:?}");
                left = *to;
            }
            assert_eq!(self.zones.len(), edges.len() + 1, "{self:?}");
            self.zones
                .iter()
                .map(|(class, _, _)| class.as_str())
                .collect()
        }
    }

    fn drawn(svg: &str) -> Drawn {
        fn attr<'s>(element: &'s str, name: &str) -> &'s str {
            let (_, value) = element
                .split_once(&format!(r#" {name}=""#))
                .unwrap_or_else(|| panic!("no {name}: {element}"));
            value.split_once('"').unwrap().0
        }
        fn number(text: &str) -> f64 {
            text.parse().unwrap_or_else(|_| panic!("no number: {text}"))
        }

        let mut zones = Vec::new();
        let mut guides = Vec::new();
        let mut zero = None;
        let mut bar = None;
        let mut ticks = Vec::new();
        for element in svg.split('<') {
            if element.starts_with("rect ") {
                let class = attr(element, "class").strip_prefix("zone ").unwrap();
                let x = number(attr(element, "x"));
                let width = number(attr(element, "width"));
                zones.push((class.to_owned(), x, x + width));
            } else if element.starts_with("line ") {
                let x = number(attr(element, "x1"));
                match attr(element, "class") {
                    "tick" => {
                        let height = f64::from(BAR_HEIGHT);
                        let span = (number(attr(element, "y1")), number(attr(element, "y2")));
                        assert_eq!(span, (0.0, height), "a tick spans the image: {svg}");
                        assert!(bar.is_none(), "a tick lies under the bar: {svg}");
                        ticks.push(x);
                    },
                    "guide" => guides.push(x),
                    "zero" => zero = Some(x),
                    class => panic!("no line {class}"),
                }
            } else if element.starts_with("path ") {
                let class = attr(element, "class").strip_prefix("bar ").unwrap();
                let d = attr(element, "d");
                let (_, base) = d.split_once('H').unwrap();
                let (base, _) = base.split_once('V').unwrap();
                let (_, tip) = d.split_once('L').unwrap();
                let (tip, _) = tip.split_once(' ').unwrap();
                bar = Some((class.to_owned(), number(tip), number(base)));
            }
        }
        Drawn {
            zones,
            guides,
            zero: zero.unwrap_or_else(|| panic!("no zero line: {svg}")),
            bar,
            ticks,
        }
    }

    /// A bar whose alert the server raised as it does, only for a change past a limit.
    fn draw(change: f64, lower: Option<f64>, upper: Option<f64>) -> Drawn {
        let alert =
            lower.is_some_and(|lower| change < lower) || upper.is_some_and(|upper| change > upper);
        drawn(&Bar::new(change, lower, upper, alert).unwrap().svg())
    }

    /// An upper limit 5% over the baseline: lower is better, like a latency.
    fn latency(change: f64) -> Drawn {
        draw(change, None, Some(5.0))
    }

    /// A lower limit 5% under the baseline: higher is better, like a throughput.
    fn throughput(change: f64) -> Drawn {
        draw(change, Some(-5.0), None)
    }

    /// Limits 5% on either side of the baseline.
    fn both(change: f64) -> Drawn {
        draw(change, Some(-5.0), Some(5.0))
    }

    /// The SVG of a bar whose alert the server raised as it does, toward `better` when given.
    fn svg(
        change: f64,
        lower: Option<f64>,
        upper: Option<f64>,
        better: Option<MeasureBetter>,
    ) -> String {
        let alert =
            lower.is_some_and(|lower| change < lower) || upper.is_some_and(|upper| change > upper);
        Bar::new(change, lower, upper, alert)
            .unwrap()
            .toward(better)
            .svg()
    }

    fn toward(change: f64, lower: Option<f64>, upper: Option<f64>, better: MeasureBetter) -> Drawn {
        drawn(&svg(change, lower, upper, Some(better)))
    }

    fn api_url() -> Url {
        "https://api.bencher.example".parse().unwrap()
    }

    // Kills zones out of order or out of place, a bar that points against its change, a color
    // that is not its zone's, and a tick away from its limit.
    #[test]
    fn lower_is_better_runs_green_then_amber_then_red() {
        for drawn in [latency(-2.0), latency(2.0), latency(6.0)] {
            assert_eq!(drawn.ticks.len(), 1, "{drawn:?}");
            assert_eq!(
                drawn.zones(&[drawn.zero, drawn.ticks[0]]),
                ["better", "worse", "alert"]
            );
        }

        let better = latency(-2.0);
        let (class, tip, base) = better.bar();
        assert_eq!(class, "better");
        assert!(tip < base && base <= better.zero, "{better:?}");

        let worse = latency(2.0);
        let (class, tip, base) = worse.bar();
        assert_eq!(class, "worse");
        assert!(tip > base && base >= worse.zero, "{worse:?}");

        let alert = latency(6.0);
        let (class, tip, base) = alert.bar();
        assert_eq!(class, "alert");
        assert!(tip > base && tip > alert.ticks[0], "{alert:?}");
    }

    // Kills a higher is better measure that keeps a lower is better track, and a bar drawn by
    // the side that is better rather than the way the number moved.
    #[test]
    fn higher_is_better_flips_the_zones_and_keeps_the_direction() {
        for drawn in [throughput(2.0), throughput(-2.0), throughput(-6.0)] {
            assert_eq!(drawn.ticks.len(), 1, "{drawn:?}");
            assert_eq!(
                drawn.zones(&[drawn.ticks[0], drawn.zero]),
                ["alert", "worse", "better"]
            );
        }

        let better = throughput(2.0);
        let (class, tip, base) = better.bar();
        assert_eq!(class, "better");
        assert!(tip > base && base >= better.zero, "{better:?}");

        let worse = throughput(-2.0);
        let (class, tip, base) = worse.bar();
        assert_eq!(class, "worse");
        assert!(tip < base && base <= worse.zero, "{worse:?}");

        let alert = throughput(-6.0);
        let (class, tip, base) = alert.bar();
        assert_eq!(class, "alert");
        assert!(tip < base && tip < alert.ticks[0], "{alert:?}");

        // A change and its mirror sit the same distance from zero.
        let (_, rise, _) = latency(2.0).bar();
        let (_, drop, _) = throughput(-2.0).bar();
        assert!((rise - latency(2.0).zero - (latency(2.0).zero - drop)).abs() < 0.05);
    }

    // Kills a bar with both limits that calls one side better, and one that points or colors
    // itself by anything but where its tip ends.
    #[test]
    fn both_limits_are_amber_between_and_red_outside() {
        for drawn in [both(2.0), both(-2.0), both(6.0), both(-6.0)] {
            assert_eq!(drawn.ticks.len(), 2, "{drawn:?}");
            assert!(drawn.ticks[0] < drawn.zero && drawn.zero < drawn.ticks[1]);
            assert_eq!(
                drawn.zones(&[drawn.ticks[0], drawn.ticks[1]]),
                ["alert", "worse", "alert"]
            );
        }

        let rise = both(2.0);
        let (class, tip, base) = rise.bar();
        assert_eq!(class, "worse");
        assert!(tip > base && base >= rise.zero, "{rise:?}");

        let drop = both(-2.0);
        let (class, tip, base) = drop.bar();
        assert_eq!(class, "worse");
        assert!(tip < base && base <= drop.zero, "{drop:?}");

        let above = both(6.0);
        let (class, tip, _) = above.bar();
        assert_eq!(class, "alert");
        assert!(tip > above.ticks[1], "{above:?}");

        let below = both(-6.0);
        let (class, tip, _) = below.bar();
        assert_eq!(class, "alert");
        assert!(tip < below.ticks[0], "{below:?}");
    }

    // Kills a bar without a limit that draws zones or ticks, a guide away from the change it
    // marks, and a bar colored as better or worse.
    #[test]
    fn no_limit_draws_an_info_bar_on_guides() {
        let rise = draw(10.0, None, None);
        assert!(rise.zones.is_empty() && rise.ticks.is_empty(), "{rise:?}");
        let (class, tip, base) = rise.bar();
        assert_eq!(class, "info");
        assert!(tip > base && base >= rise.zero, "{rise:?}");

        let (_, half, _) = draw(5.0, None, None).bar();
        let (_, drop, _) = draw(-10.0, None, None).bar();
        let (_, half_drop, _) = draw(-5.0, None, None).bar();
        let mut guides = rise.guides.clone();
        guides.sort_by(f64::total_cmp);
        for (guide, tip) in guides.iter().zip([drop, half_drop, half, tip]) {
            assert!((guide - tip).abs() < 0.05, "{guide} {tip}: {rise:?}");
        }
    }

    // Kills a bar colored by a comparison of its own, which draws amber for a value past its
    // limit by less than a percent can tell, and an alert that stops short of its limit.
    #[test]
    fn an_alert_draws_red_whatever_the_rounding() {
        let baseline = 10.0;
        let limit = 22.99;
        let value = 22.990_000_000_000_002;
        let percent = |n: f64| (n - baseline) / baseline * 100.0;
        assert!(value > limit);
        assert_eq!(percent(value).to_bits(), percent(limit).to_bits());
        let of = |value: f64, alert| {
            drawn(
                &Bar::of(
                    value.into(),
                    baseline.into(),
                    None,
                    Some(limit.into()),
                    alert,
                )
                .unwrap()
                .svg(),
            )
        };

        let alert = of(value, true);
        let (class, tip, _) = alert.bar();
        assert_eq!(class, "alert");
        assert!(tip > alert.ticks[0], "{alert:?}");

        let within = of(limit, false);
        let (class, tip, _) = within.bar();
        assert_eq!(class, "worse");
        assert!(tip <= within.ticks[0], "{within:?}");

        let below = drawn(&Bar::new(-4.99, Some(-5.0), Some(5.0), true).unwrap().svg());
        let (class, tip, _) = below.bar();
        assert_eq!(class, "alert");
        assert!(tip < below.ticks[0], "{below:?}");
    }

    // Kills an alert whose rounding step is under a pixel, so its bar ends on or short of the
    // tick it crossed and no red shows past it.
    #[test]
    fn an_alert_shows_red_past_the_tick_it_crossed() {
        for (change, lower, upper, crossed) in [
            (-1.5, -1.0, 50.0, 0),
            (7.41, -0.13, 7.4, 1),
            (-87.001, -87.0, 0.095, 0),
        ] {
            let drawn = drawn(
                &Bar::new(change, Some(lower), Some(upper), true)
                    .unwrap()
                    .svg(),
            );
            let (class, tip, base) = drawn.bar();
            assert_eq!(class, "alert");
            let tick = drawn.ticks[crossed];
            let side = if crossed == 0 { -1.0 } else { 1.0 };
            assert!(
                (tip - base) * side > 0.0,
                "the arrowhead points out: {drawn:?}"
            );
            assert!(
                (base - tick) * side >= 2.0 - 0.05,
                "the arrowhead and 2 px of the bar show past the tick: {drawn:?}"
            );
        }
    }

    // Kills an alert past a limit on the wrong side of the baseline, as a percentage threshold on
    // a negative mean sets, whose push past its tick points it against its change or leaves it
    // too short to read.
    #[test]
    fn an_alert_past_an_inverted_limit_points_the_way_its_change_moved() {
        for (change, lower, upper, side) in [
            (-0.9, 50.0, -1.0, -1.0),
            (-0.2, 8.1, -1.6, -1.0),
            (0.2, 6.9, -5.4, 1.0),
            (0.2, 1.5, -41.0, 1.0),
        ] {
            let drawn = drawn(
                &Bar::new(change, Some(lower), Some(upper), true)
                    .unwrap()
                    .svg(),
            );
            let (class, tip, base) = drawn.bar();
            assert_eq!(class, "alert");
            assert!((tip - base) * side > 0.0, "{drawn:?}");
            assert!(
                (base - drawn.zero) * side >= 2.0 - 0.05,
                "the arrowhead and 2 px of bar: {drawn:?}"
            );
        }
    }

    // Kills a drawing that reads an alert past both of its inverted limits as past the upper one,
    // while the server's check reads it as past the lower one.
    #[test]
    fn an_alert_past_both_inverted_limits_is_past_the_lower_one() {
        let both = drawn(
            &Bar::new(-30.0, Some(50.0), Some(-40.0), true)
                .unwrap()
                .svg(),
        );
        let lower = drawn(&Bar::new(-30.0, Some(50.0), None, true).unwrap().svg());
        assert_eq!(both.bar(), lower.bar());
    }

    // Kills an alert whose change rounds to zero, which draws no bar at all.
    #[test]
    fn an_alert_with_no_change_draws_a_stub_toward_its_limit() {
        for (lower, upper, side) in [(None, Some(-10.0), 1.0), (Some(10.0), None, -1.0)] {
            let drawn = drawn(&Bar::new(0.0, lower, upper, true).unwrap().svg());
            let (class, tip, base) = drawn.bar();
            assert_eq!(class, "alert");
            assert!((tip - base) * side > 0.0, "{drawn:?}");
            assert!(
                (base - drawn.zero) * side >= 2.0 - 0.05,
                "the stub is an arrowhead and 2 px of bar: {drawn:?}"
            );
        }
    }

    // Kills rounding without an alert that leaves a change past its limit, which draws a bar
    // over the red zone that no alert raised.
    #[test]
    fn without_an_alert_a_change_stops_on_its_tick() {
        for (change, lower, upper, limit) in [(5.03, -0.5, 5.04, 1), (-5.03, -5.04, 0.5, 0)] {
            let drawn = drawn(
                &Bar::new(change, Some(lower), Some(upper), false)
                    .unwrap()
                    .svg(),
            );
            let (class, tip, _) = drawn.bar();
            assert_eq!(class, "worse");
            assert!((tip - drawn.ticks[limit]).abs() < 0.05, "{drawn:?}");
        }
    }

    // Kills a limit at a place that moves with its size, a bar drawn past the image, and a clamp
    // that gives one picture many URLs.
    #[test]
    fn a_limit_sits_in_one_place_and_a_change_past_the_end_clamps() {
        assert_eq!(latency(6.0).ticks, draw(60.0, None, Some(50.0)).ticks);

        for (far, farther) in [
            (latency(40.0), latency(400.0)),
            (latency(-40.0), latency(-400.0)),
            (draw(100.0, None, None), draw(1000.0, None, None)),
        ] {
            assert_eq!(far.bar(), farther.bar());
        }
        for (far, farther) in [(40.0, 400.0), (-40.0, -400.0)] {
            let url = |change| {
                Bar::new(change, None, Some(5.0), change > 5.0)
                    .unwrap()
                    .url(&api_url())
            };
            assert_eq!(url(far), url(farther));
        }

        let (_, past, _) = latency(6.0).bar();
        let clamped = latency(400.0);
        let (class, end, _) = clamped.bar();
        assert_eq!(class, "alert");
        assert!(end > past, "{clamped:?}");
        let (_, start, _) = latency(-400.0).bar();
        assert!(
            (end - clamped.zero - (clamped.zero - start)).abs() < 0.05,
            "{start} {end}"
        );
    }

    // Kills a URL that keeps every digit, so equal bars miss each other's cache, one without its
    // drawing's version, and one that drops its alert.
    #[test]
    fn changes_that_round_alike_share_a_url() {
        let url = |change| {
            Bar::new(change, None, Some(5.04), false)
                .unwrap()
                .url(&api_url())
        };
        assert_eq!(url(1.44), url(1.41));
        assert_ne!(url(1.44), url(1.56));
        assert_eq!(
            url(1.44).as_str(),
            "https://api.bencher.example/v0/bar?v=1&c=1.4&u=5"
        );
        assert_eq!(
            Bar::new(6.0, None, Some(5.0), true)
                .unwrap()
                .url(&api_url())
                .as_str(),
            "https://api.bencher.example/v0/bar?v=1&c=6&u=5&a=1"
        );
    }

    // Kills rounding that pulls a change across its limit, against what its alert says.
    #[test]
    fn rounding_keeps_a_change_on_the_side_its_alert_says() {
        let (class, _, _) = latency(5.03).bar();
        assert_eq!(class, "alert");
        let (class, _, _) = latency(4.97).bar();
        assert_eq!(class, "worse");
        let (class, _, _) = throughput(-5.03).bar();
        assert_eq!(class, "alert");
        let (class, _, _) = throughput(-4.97).bar();
        assert_eq!(class, "worse");
    }

    // Kills a bar URL that drops the path of an API served under the console.
    #[test]
    fn the_url_keeps_the_api_path() {
        let api_url: Url = "https://bencher.example/api".parse().unwrap();
        assert_eq!(
            Bar::new(-2.0, Some(-5.0), Some(5.0), false)
                .unwrap()
                .url(&api_url)
                .as_str(),
            "https://bencher.example/api/v0/bar?v=1&c=-2&l=-5&u=5"
        );
    }

    // Kills a change read as a share of the limit, a bar without a usable baseline, and a
    // negative baseline that flips which side is worse.
    #[test]
    fn of_reads_each_value_as_a_change_from_the_baseline() {
        let of = |value: f64, baseline: f64, lower: Option<f64>, upper: Option<f64>| {
            Bar::of(
                value.into(),
                baseline.into(),
                lower.map(OrderedFloat),
                upper.map(OrderedFloat),
                false,
            )
        };
        assert_eq!(
            of(102.0, 100.0, None, Some(105.0)),
            Bar::new(2.0, None, Some(5.0), false)
        );
        assert_eq!(
            of(-90.0, -100.0, Some(-120.0), None),
            Bar::new(10.0, Some(-20.0), None, false)
        );
        assert_eq!(of(1.0, 0.0, None, Some(1.0)), None);
        assert_eq!(of(f64::NAN, 100.0, None, Some(1.0)), None);
    }

    #[test]
    fn a_number_that_is_not_finite_draws_no_bar() {
        assert_eq!(Bar::new(f64::NAN, None, None, false), None);
        assert_eq!(Bar::new(f64::INFINITY, None, None, false), None);
        assert_eq!(Bar::new(1.0, Some(f64::NEG_INFINITY), None, false), None);
        assert_eq!(Bar::new(1.0, None, Some(f64::NAN), false), None);
    }

    // Kills rounding at a scale past `f64`, which draws and links `NaN`, so the bar's own URL
    // draws no bar.
    #[test]
    fn a_limit_too_small_to_round_still_draws() {
        let bar = Bar::new(1.0, Some(-1e-310), None, false).unwrap();
        let url = bar.url(&api_url());
        let svg = bar.svg();
        assert!(!url.as_str().contains("NaN"), "{url}");
        assert!(!svg.contains("NaN"), "{svg}");
        let number = |key: &str| {
            url.query_pairs()
                .find(|(k, _)| k == key)
                .map(|(_, n)| n.parse::<f64>().unwrap())
        };
        assert_eq!(
            Bar::new(number("c").unwrap(), number("l"), None, false).map(|bar| bar.svg()),
            Some(svg)
        );
    }

    // Kills a bar drawn for no change, which would point one way or the other.
    #[test]
    fn no_change_draws_no_bar() {
        let none = latency(0.0);
        assert!(none.bar.is_none(), "{none:?}");
    }

    // Kills a direction the drawing ignores, and one that redraws a track it agrees with.
    #[test]
    fn a_direction_with_only_an_upper_limit_colors_the_sides_of_zero() {
        for change in [-2.0, 2.0, 6.0] {
            assert_eq!(
                svg(change, None, Some(5.0), Some(Lower)),
                svg(change, None, Some(5.0), None)
            );
            let drawn = toward(change, None, Some(5.0), Higher);
            assert_eq!(drawn.ticks.len(), 1, "{drawn:?}");
            assert_eq!(
                drawn.zones(&[drawn.zero, drawn.ticks[0]]),
                ["worse", "better", "alert"]
            );
        }
        assert_eq!(toward(-2.0, None, Some(5.0), Higher).bar().0, "worse");
        assert_eq!(toward(2.0, None, Some(5.0), Higher).bar().0, "better");
        assert_eq!(toward(6.0, None, Some(5.0), Higher).bar().0, "alert");
    }

    // Kills a direction that wins over a limit it disagrees with, which draws green past the
    // limit, and one that leaves the side away from the limit green.
    #[test]
    fn a_direction_with_only_a_lower_limit_keeps_red_past_the_limit() {
        for change in [-2.0, 2.0, -6.0] {
            assert_eq!(
                svg(change, Some(-5.0), None, Some(Higher)),
                svg(change, Some(-5.0), None, None)
            );
            let drawn = toward(change, Some(-5.0), None, Lower);
            assert_eq!(drawn.ticks.len(), 1, "{drawn:?}");
            assert_eq!(
                drawn.zones(&[drawn.ticks[0], drawn.zero]),
                ["alert", "better", "worse"]
            );
        }
        let better = toward(-2.0, Some(-5.0), None, Lower);
        let (class, tip, base) = better.bar();
        assert_eq!(class, "better");
        assert!(tip < base && base <= better.zero, "{better:?}");
        let worse = toward(2.0, Some(-5.0), None, Lower);
        let (class, tip, base) = worse.bar();
        assert_eq!(class, "worse");
        assert!(tip > base && base >= worse.zero, "{worse:?}");
        let alert = toward(-6.0, Some(-5.0), None, Lower);
        let (class, tip, _) = alert.bar();
        assert_eq!(class, "alert");
        assert!(tip < alert.ticks[0], "{alert:?}");
    }

    // Kills both limits with a direction that stay amber between them, and a direction whose
    // halves are swapped.
    #[test]
    fn a_direction_with_both_limits_splits_the_track_between_them() {
        for (better, halves) in [(Lower, ["better", "worse"]), (Higher, ["worse", "better"])] {
            for change in [-2.0, 2.0, -6.0, 6.0] {
                let drawn = toward(change, Some(-5.0), Some(5.0), better);
                assert_eq!(drawn.ticks.len(), 2, "{drawn:?}");
                assert_eq!(
                    drawn.zones(&[drawn.ticks[0], drawn.zero, drawn.ticks[1]]),
                    ["alert", halves[0], halves[1], "alert"]
                );
            }
            assert_eq!(
                toward(-2.0, Some(-5.0), Some(5.0), better).bar().0,
                halves[0]
            );
            assert_eq!(
                toward(2.0, Some(-5.0), Some(5.0), better).bar().0,
                halves[1]
            );
            assert_eq!(toward(-6.0, Some(-5.0), Some(5.0), better).bar().0, "alert");
            assert_eq!(toward(6.0, Some(-5.0), Some(5.0), better).bar().0, "alert");
        }
    }

    // Kills a bar without a limit that stays blue with a direction, one that drops its guides,
    // and one that draws a tick or a red zone with no limit to cross.
    #[test]
    fn a_direction_without_a_limit_colors_its_side() {
        for (better, sides) in [(Lower, ["better", "worse"]), (Higher, ["worse", "better"])] {
            for change in [-5.0, 5.0] {
                let drawn = toward(change, None, None, better);
                assert!(drawn.ticks.is_empty(), "{drawn:?}");
                assert_eq!(drawn.guides.len(), 4, "{drawn:?}");
                assert_eq!(drawn.zones(&[drawn.zero]), sides);
            }
            let (class, tip, base) = toward(-5.0, None, None, better).bar();
            assert_eq!(class, sides[0]);
            assert!(tip < base, "points left");
            let (class, tip, base) = toward(5.0, None, None, better).bar();
            assert_eq!(class, sides[1]);
            assert!(tip > base, "points right");
        }
    }

    // Kills a direction that recolors an alert, and one that undoes how an alert's tip shows past
    // its tick and points the way its change moved.
    #[test]
    fn an_alert_draws_as_it_did_whatever_the_direction() {
        for (change, lower, upper) in [
            (-6.0, Some(-5.0), None),
            (6.0, None, Some(5.0)),
            (6.0, Some(-5.0), Some(5.0)),
            (-1.5, Some(-1.0), Some(50.0)),
            (7.41, Some(-0.13), Some(7.4)),
            (-87.001, Some(-87.0), Some(0.095)),
            (-0.9, Some(50.0), Some(-1.0)),
            (-0.2, Some(8.1), Some(-1.6)),
            (0.0, None, Some(-10.0)),
        ] {
            let plain = drawn(&Bar::new(change, lower, upper, true).unwrap().svg());
            for better in [Lower, Higher] {
                let drawn = drawn(
                    &Bar::new(change, lower, upper, true)
                        .unwrap()
                        .toward(Some(better))
                        .svg(),
                );
                assert_eq!(drawn.bar(), plain.bar(), "{better:?}: {drawn:?}");
                assert_eq!(drawn.ticks, plain.ticks, "{better:?}: {drawn:?}");
            }
        }
    }

    // Kills a direction that splits a track with no room between its limits, which draws a red
    // track under a green or amber bar that no alert raised.
    #[test]
    fn limits_with_no_room_between_them_draw_as_without_a_direction() {
        for (change, lower, upper) in [(-28.0, -28.0, -28.0), (2.0, 2.0, 2.0), (-3.0, 4.0, -6.0)] {
            let plain = svg(change, Some(lower), Some(upper), None);
            for better in [Lower, Higher] {
                assert_eq!(
                    svg(change, Some(lower), Some(upper), Some(better)),
                    plain,
                    "{change} {lower} {upper} {better:?}"
                );
            }
        }
        let url = Bar::new(-28.0, Some(-28.0), Some(-28.0), false)
            .unwrap()
            .toward(Some(Lower))
            .url(&api_url());
        assert_eq!(
            url.as_str(),
            "https://api.bencher.example/v0/bar?v=1&c=-28&l=-28&u=-28&d=l"
        );
    }

    // Kills a URL that drops its direction, one that names it so the endpoint cannot read it
    // back, and a key the endpoint reads that no URL writes.
    #[test]
    fn a_direction_rides_in_the_url() {
        let bar = Bar::new(6.0, None, Some(5.0), true).unwrap();
        for (better, expected) in [
            (
                Lower,
                "https://api.bencher.example/v0/bar?v=1&c=6&u=5&d=l&a=1",
            ),
            (
                Higher,
                "https://api.bencher.example/v0/bar?v=1&c=6&u=5&d=h&a=1",
            ),
        ] {
            let url = bar.toward(Some(better)).url(&api_url());
            assert_eq!(url.as_str(), expected);
            let key = url
                .query_pairs()
                .find(|(key, _)| key == "d")
                .map(|(_, d)| d.into_owned())
                .unwrap();
            assert_eq!(better_from_key(&key), Some(better), "{url}");
        }
        for key in ["", "x", "lh", "L", "lower"] {
            assert_eq!(better_from_key(key), None, "{key}");
        }
    }

    // Kills a drawing without a direction that differs from the one before directions, so a
    // bar already in a comment, or cached under its URL, changes.
    #[test]
    fn without_a_direction_a_bar_draws_as_before() {
        for (change, lower, upper, before) in [
            (2.0, None, Some(5.0), BEFORE_UPPER),
            (2.0, Some(-5.0), None, BEFORE_LOWER),
            (-2.0, Some(-5.0), Some(5.0), BEFORE_BOTH),
            (-5.0, None, None, BEFORE_NONE),
            (6.0, None, Some(5.0), BEFORE_ALERT),
        ] {
            assert_eq!(
                svg(change, lower, upper, None),
                format!("{BEFORE_HEAD}{before}")
            );
        }
    }

    /// The drawing before directions, in front of each body below.
    const BEFORE_HEAD: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="20" viewBox="0 0 120 20"><style>.zone{fill-opacity:.15}.better{fill:#1a7f37}.worse{fill:#9a6700}.alert{fill:#d1242f}.info{fill:#0969da}.zero,.guide{stroke:#59636e}.guide{stroke-dasharray:1 2}.tick{stroke:#717a85;stroke-width:2}@media (prefers-color-scheme:dark){.better{fill:#3fb950}.worse{fill:#d29922}.alert{fill:#f85149}.info{fill:#4493f8}.zero,.guide{stroke:#9198a1}}</style>"#;
    const BEFORE_UPPER: &str = r#"<rect class="zone better" x="0.0" y="0" width="60.0" height="20"/><rect class="zone worse" x="60.0" y="0" width="38.7" height="20"/><rect class="zone alert" x="98.7" y="0" width="21.3" height="20"/><line class="tick" x1="98.7" y1="0" x2="98.7" y2="20"/><line class="zero" x1="60" y1="0" x2="60" y2="20"/><path class="bar worse" d="M60 7H69.5V3L75.5 10L69.5 17V13H60Z"/></svg>"#;
    const BEFORE_LOWER: &str = r#"<rect class="zone alert" x="0.0" y="0" width="21.3" height="20"/><rect class="zone worse" x="21.3" y="0" width="38.7" height="20"/><rect class="zone better" x="60.0" y="0" width="60.0" height="20"/><line class="tick" x1="21.3" y1="0" x2="21.3" y2="20"/><line class="zero" x1="60" y1="0" x2="60" y2="20"/><path class="bar better" d="M60 7H69.5V3L75.5 10L69.5 17V13H60Z"/></svg>"#;
    const BEFORE_BOTH: &str = r#"<rect class="zone alert" x="0.0" y="0" width="21.3" height="20"/><rect class="zone worse" x="21.3" y="0" width="77.4" height="20"/><rect class="zone alert" x="98.7" y="0" width="21.3" height="20"/><line class="tick" x1="21.3" y1="0" x2="21.3" y2="20"/><line class="tick" x1="98.7" y1="0" x2="98.7" y2="20"/><line class="zero" x1="60" y1="0" x2="60" y2="20"/><path class="bar worse" d="M60 7H50.5V3L44.5 10L50.5 17V13H60Z"/></svg>"#;
    const BEFORE_NONE: &str = r#"<line class="guide" x1="21.3" y1="0" x2="21.3" y2="20"/><line class="guide" x1="40.7" y1="0" x2="40.7" y2="20"/><line class="guide" x1="79.3" y1="0" x2="79.3" y2="20"/><line class="guide" x1="98.7" y1="0" x2="98.7" y2="20"/><line class="zero" x1="60" y1="0" x2="60" y2="20"/><path class="bar info" d="M60 7H46.7V3L40.7 10L46.7 17V13H60Z"/></svg>"#;
    const BEFORE_ALERT: &str = r#"<rect class="zone better" x="0.0" y="0" width="60.0" height="20"/><rect class="zone worse" x="60.0" y="0" width="38.7" height="20"/><rect class="zone alert" x="98.7" y="0" width="21.3" height="20"/><line class="tick" x1="98.7" y1="0" x2="98.7" y2="20"/><line class="zero" x1="60" y1="0" x2="60" y2="20"/><path class="bar alert" d="M60 7H100.7V3L106.7 10L100.7 17V13H60Z"/></svg>"#;
}
