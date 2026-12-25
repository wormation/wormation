use std::io::Cursor;

use image::{ImageError, ImageFormat, ImageReader, Limits};
use tonic::Status;
use wormation_db::appearance::Logo;

use super::pb;

pub async fn validate_upload(data: Vec<u8>) -> Result<Logo, Status> {
    if data.is_empty() || data.len() > 512 * 1024 {
        return Err(Status::invalid_argument(
            "logo must be between 1 byte and 512 KiB",
        ));
    }
    tokio::task::spawn_blocking(move || decode(data))
        .await
        .map_err(|error| {
            tracing::error!(%error, "logo validation failed");
            Status::internal("could not validate the logo")
        })?
}

fn decode(data: Vec<u8>) -> Result<Logo, Status> {
    let format = match image::guess_format(&data) {
        Ok(format @ (ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP)) => format,
        _ => {
            return Err(Status::invalid_argument(
                "logo must be a PNG, JPEG, or WebP image",
            ));
        }
    };
    let mut reader = ImageReader::with_format(Cursor::new(&data), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    limits.max_alloc = Some(16 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().map_err(|error| match error {
        ImageError::Limits(_) => {
            Status::invalid_argument("logo must fit within 1024 × 1024 pixels")
        }
        _ => Status::invalid_argument("could not decode the logo image"),
    })?;
    Ok(Logo {
        mime_type: format.to_mime_type().into(),
        data,
    })
}

pub fn to_proto(logo: Logo) -> pb::InstanceLogo {
    pb::InstanceLogo {
        mime_type: logo.mime_type,
        data: logo.data,
    }
}

#[cfg(test)]
mod tests {
    use super::super::{SystemApi, SystemService};
    use super::*;
    use image::{DynamicImage, RgbImage};
    use pb::{
        InstanceLogoVariant::{Dark, Light, Unspecified},
        set_instance_logo_request::Change,
    };
    use tonic::{Code, Request};
    use wormation_auth::{ApiToken, Principal, Role, Scope};

    #[sqlx::test(migrator = "wormation_db::MIGRATOR")]
    #[ignore = "needs Postgres (just test-db)"]
    async fn variant_access_validation_and_legacy_writes(pool: wormation_db::PgPool) {
        let api = SystemApi::new(
            pool.clone(),
            None,
            None,
            wormation_app::events::RunEvents::start(pool),
            Default::default(),
        );
        let admin = Principal {
            user_id: Some(wormation_db::Uuid::new_v4()),
            tenant_id: wormation_db::DEFAULT_TENANT_ID,
            email: "admin@example.test".into(),
            display_name: "Admin".into(),
            api_token: None,
            role: Role::Owner,
            super_admin: true,
        };
        let mut tenant = admin.clone();
        tenant.super_admin = false;
        let mut delegated = admin.clone();
        delegated.api_token = Some(ApiToken {
            id: wormation_db::Uuid::new_v4(),
            scopes: [Scope::Admin].into(),
        });
        let request = |variant, change, user: Option<&Principal>| {
            let mut req = Request::new(pb::SetInstanceLogoRequest { variant, change });
            if let Some(user) = user {
                req.extensions_mut().insert(user.clone());
            }
            req
        };
        for variant in [Light as i32, Dark as i32] {
            for user in [None, Some(&tenant), Some(&delegated)] {
                let req = request(variant, Some(Change::Reset(())), user);
                assert_eq!(
                    api.set_instance_logo(req).await.unwrap_err().code(),
                    Code::PermissionDenied
                );
            }
            for change in [
                None,
                Some(Change::Upload(vec![])),
                Some(Change::Upload(vec![0; 524289])),
                Some(Change::Upload(image_bytes(1025, ImageFormat::Png))),
                Some(Change::Upload(b"<svg/>".to_vec())),
            ] {
                let req = request(variant, change, Some(&admin));
                assert_eq!(
                    api.set_instance_logo(req).await.unwrap_err().code(),
                    Code::InvalidArgument
                );
            }
        }
        let bad = request(99, Some(Change::Reset(())), Some(&admin));
        assert_eq!(
            api.set_instance_logo(bad).await.unwrap_err().code(),
            Code::InvalidArgument
        );
        let dark = image_bytes(32, ImageFormat::WebP);
        let light = image_bytes(16, ImageFormat::Png);
        for (variant, bytes) in [(Dark, &dark), (Unspecified, &light)] {
            let req = request(
                variant as i32,
                Some(Change::Upload(bytes.clone())),
                Some(&admin),
            );
            let saved = api.set_instance_logo(req).await.unwrap().into_inner();
            assert_eq!(saved.dark_logo.unwrap().data, dark);
        }
        let public = api
            .get_appearance_defaults(Request::new(pb::GetAppearanceDefaultsRequest {}))
            .await
            .unwrap()
            .into_inner();
        assert_eq!(public.logo.unwrap().data, light);
        assert_eq!(public.dark_logo.unwrap().data, dark);
        let req = request(Unspecified as i32, Some(Change::Reset(())), Some(&admin));
        let reset = api.set_instance_logo(req).await.unwrap().into_inner();
        assert!(reset.logo.is_none());
        assert_eq!(reset.dark_logo.unwrap().data, dark);
    }

    fn image_bytes(width: u32, format: ImageFormat) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(RgbImage::new(width, 10))
            .write_to(&mut bytes, format)
            .unwrap();
        bytes.into_inner()
    }

    #[tokio::test]
    async fn validates_logo_content_and_limits() {
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::WebP] {
            let data = image_bytes(32, format);
            let logo = validate_upload(data.clone()).await.unwrap();
            assert_eq!(logo.mime_type, format.to_mime_type());
            assert_eq!(logo.data, data);
            assert!(validate_upload(image_bytes(1025, format)).await.is_err());
        }

        assert!(validate_upload(Vec::new()).await.is_err());
        assert!(validate_upload(vec![0; 512 * 1024 + 1]).await.is_err());
        assert!(validate_upload(b"<svg/>".to_vec()).await.is_err());
        assert!(
            validate_upload(b"\x89PNG\r\n\x1a\n".to_vec())
                .await
                .is_err()
        );
    }
}
