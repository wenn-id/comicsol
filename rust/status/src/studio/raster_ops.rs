use super::*;

impl StudioGateway {
    pub(super) fn raster_validate(&self, params: &Value) -> Result<Value> {
        let staging_input = req_str(params, "staging_input")?;
        let min_dim = match params.get("min_dimension") {
            None => 1,
            Some(value) => value
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n > 0)
                .ok_or_else(|| Error::invalid("min_dimension must be a positive integer"))?,
        };
        let require_opaque_png = match params.get("require_opaque_png") {
            None => false,
            Some(value) => value
                .as_bool()
                .ok_or_else(|| Error::invalid("require_opaque_png must be boolean"))?,
        };
        let bytes = self.read_staging_bytes(staging_input, MAX_RASTER_BYTES)?;
        let sha256 = bytes_hash(&bytes);
        let (decoded, format, _encoded_size, orientation) = raster::normalization_source(&bytes)
            .map_err(|err| match err {
                RasterError::UnsupportedFormat => {
                    Error::image("source image format must be PNG, JPEG, or WEBP")
                }
                RasterError::PixelLimitExceeded => {
                    Error::image("source image exceeds the decoded pixel limit")
                }
                RasterError::Unreadable => Error::image("source is not a readable image"),
            })?;
        let has_alpha = matches!(
            decoded.color(),
            ColorType::La8
                | ColorType::Rgba8
                | ColorType::La16
                | ColorType::Rgba16
                | ColorType::Rgba32F
        );
        let (width, height) = (decoded.width(), decoded.height());
        if require_opaque_png && (format != ImageFormat::Png || has_alpha) {
            return Err(Error::image(
                "raster must be an opaque PNG without transparency",
            ));
        }
        if width < min_dim || height < min_dim {
            return Err(Error::image(format!(
                "raster dimensions must both be at least {min_dim}px"
            )));
        }
        let format_name = match format {
            ImageFormat::Png => "PNG",
            ImageFormat::Jpeg => "JPEG",
            ImageFormat::WebP => "WEBP",
            _ => "UNKNOWN",
        };
        Ok(json!({
            "valid": true,
            "format": format_name,
            "width": width,
            "height": height,
            "exif_orientation": orientation,
            "has_alpha": has_alpha,
            "sha256": sha256,
            "size_bytes": bytes.len(),
        }))
    }

    pub(super) fn raster_normalize(&self, params: &Value) -> Result<Value> {
        let staging_input = req_str(params, "staging_input")?;
        let staging_output = req_str(params, "staging_output")?;
        let width = params
            .get("width")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v > 0)
            .ok_or_else(|| Error::invalid("target width must be a positive integer"))?;
        let height = params
            .get("height")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v > 0)
            .ok_or_else(|| Error::invalid("target height must be a positive integer"))?;
        if width > raster::MAX_DIMENSION
            || height > raster::MAX_DIMENSION
            || u64::from(width) * u64::from(height) > MAX_PIXELS
        {
            return Err(Error::invalid(
                "target size exceeds the decoded pixel limit",
            ));
        }
        let mode = params
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("exact");
        if !matches!(mode, "exact" | "fit" | "crop") {
            return Err(Error::invalid(
                "normalization mode must be one of exact, fit, or crop",
            ));
        }
        let bytes = self.read_staging_bytes(staging_input, MAX_RASTER_BYTES)?;
        let (encoded, _) = normalization::normalize_bytes(&bytes, width, height, mode)?;
        let sha256 = bytes_hash(&encoded);
        let size_bytes = encoded.len();
        self.write_staging_bytes(staging_output, &encoded)?;
        Ok(json!({
            "staging_output": staging_output,
            "media_type": "image/png",
            "width": width,
            "height": height,
            "sha256": sha256,
            "size_bytes": size_bytes,
        }))
    }
}
