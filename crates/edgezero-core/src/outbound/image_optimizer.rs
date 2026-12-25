use super::{
    OutboundCachePolicy, OutboundCropFocus, OutboundImageFormat, OutboundImageOptimizerOptions,
    OutboundImageOptimizerRegion, OutboundRequest, OutboundResizeFilter,
};
use crate::error::EdgeError;
use crate::http::Method;

impl OutboundImageOptimizerOptions {
    /// Selects a nonzero crop ratio and validates both percentage coordinates, if present.
    ///
    /// # Errors
    /// Returns a client error for zero ratio dimensions or a coordinate above 100.
    #[inline]
    pub fn crop(
        mut self,
        width: u32,
        height: u32,
        focus: OutboundCropFocus,
    ) -> Result<Self, EdgeError> {
        if width == 0 || height == 0 {
            return Err(EdgeError::bad_request(
                "image optimizer crop dimensions must be nonzero",
            ));
        }
        if matches!(focus, OutboundCropFocus::Percent { x, y } if x > 100 || y > 100) {
            return Err(EdgeError::bad_request(
                "image optimizer crop percentages must be between 0 and 100",
            ));
        }
        self.crop = Some((width, height, focus));
        Ok(self)
    }

    #[must_use]
    #[inline]
    pub fn crop_setting(&self) -> Option<(u32, u32, OutboundCropFocus)> {
        self.crop
    }

    #[must_use]
    #[inline]
    pub fn format(mut self, format: OutboundImageFormat) -> Self {
        self.format = Some(format);
        self
    }

    #[must_use]
    #[inline]
    pub fn format_setting(&self) -> Option<OutboundImageFormat> {
        self.format
    }

    /// Selects a nonzero output height.
    ///
    /// # Errors
    /// Returns a client error for zero.
    #[inline]
    pub fn height(mut self, height: u32) -> Result<Self, EdgeError> {
        if height == 0 {
            return Err(EdgeError::bad_request(
                "image optimizer height must be nonzero",
            ));
        }
        self.height = Some(height);
        Ok(self)
    }

    #[must_use]
    #[inline]
    pub fn height_setting(&self) -> Option<u32> {
        self.height
    }

    #[must_use]
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    #[inline]
    pub fn preserve_origin_query(mut self, preserve: bool) -> Self {
        self.preserve_origin_query = preserve;
        self
    }

    #[must_use]
    #[inline]
    pub fn preserve_origin_query_setting(&self) -> bool {
        self.preserve_origin_query
    }

    /// Selects quality in the inclusive 0..=100 range.
    ///
    /// # Errors
    /// Returns a client error for values above 100.
    #[inline]
    pub fn quality(mut self, quality: u8) -> Result<Self, EdgeError> {
        if quality > 100 {
            return Err(EdgeError::bad_request(
                "image optimizer quality must be between 0 and 100",
            ));
        }
        self.quality = Some(quality);
        Ok(self)
    }

    #[must_use]
    #[inline]
    pub fn quality_setting(&self) -> Option<u8> {
        self.quality
    }

    #[must_use]
    #[inline]
    pub fn region(mut self, region: OutboundImageOptimizerRegion) -> Self {
        self.region = Some(region);
        self
    }

    #[must_use]
    #[inline]
    pub fn region_setting(&self) -> Option<&OutboundImageOptimizerRegion> {
        self.region.as_ref()
    }

    #[must_use]
    #[inline]
    pub fn resize_filter(mut self, filter: OutboundResizeFilter) -> Self {
        self.resize_filter = Some(filter);
        self
    }

    #[must_use]
    #[inline]
    pub fn resize_filter_setting(&self) -> Option<OutboundResizeFilter> {
        self.resize_filter
    }

    /// Selects a nonzero output width.
    ///
    /// # Errors
    /// Returns a client error for zero.
    #[inline]
    pub fn width(mut self, width: u32) -> Result<Self, EdgeError> {
        if width == 0 {
            return Err(EdgeError::bad_request(
                "image optimizer width must be nonzero",
            ));
        }
        self.width = Some(width);
        Ok(self)
    }

    #[must_use]
    #[inline]
    pub fn width_setting(&self) -> Option<u32> {
        self.width
    }
}

impl OutboundImageOptimizerRegion {
    #[must_use]
    #[inline]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Asia => "asia",
            Self::Australia => "australia",
            Self::EuCentral => "eu_central",
            Self::EuWest => "eu_west",
            Self::UsCentral => "us_central",
            Self::UsEast => "us_east",
            Self::UsWest => "us_west",
        }
    }

    /// Accepts exactly the seven region tokens serialized by Fastly SDK 0.13.3.
    ///
    /// # Errors
    /// Returns a fixed client error for any other token, without echoing input.
    #[inline]
    pub fn parse(token: &str) -> Result<Self, EdgeError> {
        let region = match token {
            "asia" => Self::Asia,
            "australia" => Self::Australia,
            "eu_central" => Self::EuCentral,
            "eu_west" => Self::EuWest,
            "us_central" => Self::UsCentral,
            "us_east" => Self::UsEast,
            "us_west" => Self::UsWest,
            _ => return Err(EdgeError::bad_request("invalid image optimizer region")),
        };
        Ok(region)
    }
}

pub(super) fn validate_options(request: &OutboundRequest) -> Result<(), EdgeError> {
    let Some(options) = request.image_optimizer_options() else {
        return Ok(());
    };
    if !matches!(request.method(), &Method::GET | &Method::HEAD) {
        return Err(EdgeError::internal(anyhow::anyhow!(
            "image_optimizer requires GET or HEAD"
        )));
    }
    if request.cache_policy != OutboundCachePolicy::PlatformDefault {
        return Err(EdgeError::internal(anyhow::anyhow!(
            "image_optimizer requires default cache policy"
        )));
    }
    if options.region_setting().is_none() {
        return Err(EdgeError::internal(anyhow::anyhow!(
            "image_optimizer requires an explicit region"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::{
        EdgeError, OutboundCropFocus, OutboundImageFormat, OutboundImageOptimizerOptions,
        OutboundImageOptimizerRegion, OutboundRequest, OutboundResizeFilter,
    };

    #[test]
    fn image_optimizer_dispatch_rejects_missing_region_method_and_cache_bypass() {
        use crate::http::Method;
        use crate::outbound::{OutboundCachePolicy, OutboundSendMode, validate_for_dispatch};

        let options =
            OutboundImageOptimizerOptions::new().region(OutboundImageOptimizerRegion::Asia);
        for request in [
            OutboundRequest::get("https://example.com/image")
                .unwrap()
                .image_optimizer(OutboundImageOptimizerOptions::new()),
            OutboundRequest::new(Method::POST, "https://example.com/image".parse().unwrap())
                .unwrap()
                .image_optimizer(options.clone()),
            OutboundRequest::get("https://example.com/image")
                .unwrap()
                .image_optimizer(options.clone())
                .cache_policy(OutboundCachePolicy::Bypass),
        ] {
            let error = validate_for_dispatch(&request, OutboundSendMode::Send)
                .expect_err("invalid optimizer combination");
            assert!(matches!(error, EdgeError::Internal { .. }));
            assert!(error.message().contains("image_optimizer"));
        }
        for method in [Method::GET, Method::HEAD] {
            let request =
                OutboundRequest::new(method, "https://example.com/image".parse().unwrap())
                    .unwrap()
                    .image_optimizer(options.clone());
            validate_for_dispatch(&request, OutboundSendMode::Send).expect("valid native request");
        }
    }

    #[test]
    fn tagged_optimizer_rejection_never_polls_uploads_or_changes_signing() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::task::Poll;

        use futures_util::stream::poll_fn;

        use crate::Body;
        use crate::http::{HeaderValue, Method};
        use crate::outbound::{OutboundCachePolicy, OutboundSendMode, validate_for_dispatch};

        let polls = Arc::new(AtomicUsize::new(0));
        let options =
            OutboundImageOptimizerOptions::new().region(OutboundImageOptimizerRegion::Asia);
        for mode in [
            OutboundSendMode::Send,
            OutboundSendMode::Begin,
            OutboundSendMode::Batch,
            OutboundSendMode::Follow,
        ] {
            let body_polls = Arc::clone(&polls);
            let request = OutboundRequest::get("https://origin.example.com/image?signature=a%2Fb")
                .expect("request")
                .header("authorization", "fixture-signature")
                .expect("signature")
                .cache_policy(OutboundCachePolicy::PlatformDefaultWithSurrogateKey(
                    HeaderValue::from_static("example-all example-reader-0123"),
                ))
                .image_optimizer(options.clone())
                .body(Body::from_stream(poll_fn(move |_cx| {
                    body_polls.fetch_add(1, Ordering::SeqCst);
                    Poll::Pending
                })));
            let error =
                validate_for_dispatch(&request, mode).expect_err("optimizer cannot retain tags");
            assert_eq!(error.status().as_u16(), 500);
            assert_eq!(request.headers()["authorization"], "fixture-signature");
            assert_eq!(request.uri().query(), Some("signature=a%2Fb"));
        }
        assert_eq!(polls.load(Ordering::SeqCst), 0);
        let signed = |method| {
            OutboundRequest::new(
                method,
                "https://origin.example.com/image?signature=a%2Fb"
                    .parse()
                    .expect("URI"),
            )
            .expect("request")
            .header("authorization", "fixture-signature")
            .expect("signature")
        };
        let bypass_head = signed(Method::HEAD).cache_policy(OutboundCachePolicy::Bypass);
        validate_for_dispatch(&bypass_head, OutboundSendMode::Send).expect("signed bypass HEAD");
        let optimized_get = signed(Method::GET).image_optimizer(options);
        validate_for_dispatch(&optimized_get, OutboundSendMode::Send)
            .expect("signed default optimized GET");
        assert_eq!(
            optimized_get.cache_policy_setting(),
            &OutboundCachePolicy::PlatformDefault
        );
    }

    #[test]
    fn image_optimizer_defaults_leave_every_selector_unset() {
        let options = OutboundImageOptimizerOptions::new();
        assert_eq!(options, OutboundImageOptimizerOptions::default());
        assert!(options.region_setting().is_none());
        assert!(!options.preserve_origin_query_setting());
        assert!(options.format_setting().is_none());
        assert!(options.quality_setting().is_none());
        assert!(options.resize_filter_setting().is_none());
        assert!(options.width_setting().is_none());
        assert!(options.height_setting().is_none());
        assert!(options.crop_setting().is_none());
    }

    #[test]
    fn image_optimizer_regions_match_the_pinned_sdk_tokens() {
        for (token, region) in [
            ("asia", OutboundImageOptimizerRegion::Asia),
            ("australia", OutboundImageOptimizerRegion::Australia),
            ("eu_central", OutboundImageOptimizerRegion::EuCentral),
            ("eu_west", OutboundImageOptimizerRegion::EuWest),
            ("us_central", OutboundImageOptimizerRegion::UsCentral),
            ("us_east", OutboundImageOptimizerRegion::UsEast),
            ("us_west", OutboundImageOptimizerRegion::UsWest),
        ] {
            assert_eq!(
                OutboundImageOptimizerRegion::parse(token).expect("SDK region"),
                region,
                "{token:?}: parsed SDK region",
            );
            assert_eq!(region.as_str(), token, "{token:?}: wire token");
            let options = OutboundImageOptimizerOptions::new().region(region);
            assert_eq!(options.region_setting(), Some(&region), "{token:?}: option");
        }

        for token in [
            "",
            "US_EAST",
            "us-east",
            " us_east",
            "us_east ",
            "us_east\n",
            "us_east\0",
            "europe",
            "global",
            "asia/token-secret",
            "\u{e9}",
        ] {
            let error = OutboundImageOptimizerRegion::parse(token).expect_err("invalid region");
            assert!(
                matches!(error, EdgeError::BadRequest { .. }),
                "{token:?}: category"
            );
            assert!(
                !error.to_string().contains("token-secret"),
                "{token:?}: redacted"
            );
        }
    }

    #[test]
    fn image_optimizer_quality_accepts_exactly_zero_through_one_hundred() {
        for quality in 0_u8..=u8::MAX {
            let result = OutboundImageOptimizerOptions::new().quality(quality);
            if quality <= 100 {
                assert_eq!(
                    result.expect("valid quality").quality_setting(),
                    Some(quality)
                );
            } else {
                assert!(matches!(result, Err(EdgeError::BadRequest { .. })));
            }
        }
    }

    #[test]
    fn image_optimizer_dimensions_and_crop_reject_zero_without_invented_maxima() {
        for dimension in [0, 1, u32::MAX] {
            let width = OutboundImageOptimizerOptions::new().width(dimension);
            let height = OutboundImageOptimizerOptions::new().height(dimension);
            if dimension == 0 {
                assert!(matches!(width, Err(EdgeError::BadRequest { .. })));
                assert!(matches!(height, Err(EdgeError::BadRequest { .. })));
            } else {
                assert_eq!(
                    width.expect("positive width").width_setting(),
                    Some(dimension)
                );
                assert_eq!(
                    height.expect("positive height").height_setting(),
                    Some(dimension)
                );
            }
        }
        for (width, height) in [(0, 0), (0, 1), (1, 0), (1, 1), (u32::MAX, u32::MAX)] {
            let result = OutboundImageOptimizerOptions::new().crop(
                width,
                height,
                OutboundCropFocus::Default,
            );
            if width == 0 || height == 0 {
                assert!(matches!(result, Err(EdgeError::BadRequest { .. })));
            } else {
                assert_eq!(
                    result.expect("positive ratio").crop_setting(),
                    Some((width, height, OutboundCropFocus::Default))
                );
            }
        }
    }

    #[test]
    fn image_optimizer_crop_checks_both_public_percent_payloads() {
        for (x, y) in [
            (0, 0),
            (0, 100),
            (100, 0),
            (100, 100),
            (101, 0),
            (0, 101),
            (255, 255),
        ] {
            let focus = OutboundCropFocus::Percent { x, y };
            let result = OutboundImageOptimizerOptions::new().crop(16, 9, focus);
            if x <= 100 && y <= 100 {
                assert_eq!(
                    result.expect("percent focus").crop_setting(),
                    Some((16, 9, focus))
                );
            } else {
                assert!(matches!(result, Err(EdgeError::BadRequest { .. })));
            }
        }
        for focus in [OutboundCropFocus::Default, OutboundCropFocus::Smart] {
            assert_eq!(
                OutboundImageOptimizerOptions::new()
                    .crop(16, 9, focus)
                    .expect("focus")
                    .crop_setting(),
                Some((16, 9, focus))
            );
        }
    }

    #[test]
    fn image_optimizer_readbacks_preserve_independent_settings_and_replacement() {
        let region = OutboundImageOptimizerRegion::EuWest;
        let options = OutboundImageOptimizerOptions::new()
            .region(region)
            .preserve_origin_query(true)
            .format(OutboundImageFormat::WebP)
            .quality(0)
            .expect("quality")
            .quality(100)
            .expect("quality replacement")
            .resize_filter(OutboundResizeFilter::Lanczos3)
            .width(320)
            .expect("width")
            .height(180)
            .expect("height")
            .crop(16, 9, OutboundCropFocus::Percent { x: 20, y: 80 })
            .expect("crop");
        assert_eq!(options.region_setting(), Some(&region));
        assert!(options.preserve_origin_query_setting());
        assert_eq!(options.format_setting(), Some(OutboundImageFormat::WebP));
        assert_eq!(options.quality_setting(), Some(100));
        assert_eq!(
            options.resize_filter_setting(),
            Some(OutboundResizeFilter::Lanczos3)
        );
        assert_eq!(options.width_setting(), Some(320));
        assert_eq!(options.height_setting(), Some(180));
        assert_eq!(
            options.crop_setting(),
            Some((16, 9, OutboundCropFocus::Percent { x: 20, y: 80 }))
        );
        let changed = options
            .clone()
            .preserve_origin_query(false)
            .format(OutboundImageFormat::Auto)
            .resize_filter(OutboundResizeFilter::Nearest)
            .width(1)
            .expect("width replacement")
            .height(2)
            .expect("height replacement")
            .crop(1, 2, OutboundCropFocus::Smart)
            .expect("crop replacement")
            .region(OutboundImageOptimizerRegion::Asia);
        assert_eq!(
            changed.region_setting(),
            Some(&OutboundImageOptimizerRegion::Asia)
        );
        assert!(!changed.preserve_origin_query_setting());
        assert_eq!(changed.format_setting(), Some(OutboundImageFormat::Auto));
        assert_eq!(
            changed.resize_filter_setting(),
            Some(OutboundResizeFilter::Nearest)
        );
        assert_eq!(changed.width_setting(), Some(1));
        assert_eq!(changed.height_setting(), Some(2));
        assert_eq!(
            changed.crop_setting(),
            Some((1, 2, OutboundCropFocus::Smart))
        );
        assert_eq!(options.clone(), options);
        assert_ne!(changed, options);
        let request = OutboundRequest::get("https://example.com/image")
            .expect("request")
            .image_optimizer(options.clone());
        assert_eq!(request.image_optimizer_options(), Some(&options));
        let parts = request.into_parts();
        assert_eq!(parts.image_optimizer, Some(options.clone()));
        let rebuilt = OutboundRequest::from_parts(parts).expect("request round trip");
        assert_eq!(rebuilt.image_optimizer_options(), Some(&options));
    }

    #[test]
    fn image_optimizer_all_selectors_have_copy_equality_readback() {
        for format in [
            OutboundImageFormat::Auto,
            OutboundImageFormat::Avif,
            OutboundImageFormat::Gif,
            OutboundImageFormat::Jpeg,
            OutboundImageFormat::JpegXl,
            OutboundImageFormat::Mp4,
            OutboundImageFormat::Png,
            OutboundImageFormat::WebP,
        ] {
            assert_eq!(
                OutboundImageOptimizerOptions::new()
                    .format(format)
                    .format_setting(),
                Some(format)
            );
        }
        for filter in [
            OutboundResizeFilter::Nearest,
            OutboundResizeFilter::Bilinear,
            OutboundResizeFilter::Bicubic,
            OutboundResizeFilter::Lanczos2,
            OutboundResizeFilter::Lanczos3,
        ] {
            assert_eq!(
                OutboundImageOptimizerOptions::new()
                    .resize_filter(filter)
                    .resize_filter_setting(),
                Some(filter)
            );
        }
    }
}
