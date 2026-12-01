mod admin_files;
mod app_files;
mod preview_files;
mod site_files;

use axum::http::header::CONTENT_TYPE;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};

pub struct Asset {
    pub name: &'static str,
    pub content_type: &'static str,
    pub bytes: &'static [u8],
}

pub struct Bundle {
    pub asset_prefix: &'static str,
    pub index: &'static str,
    pub assets: &'static [Asset],
}

pub const ADMIN: Bundle = Bundle {
    asset_prefix: "/admin/assets/",
    index: admin_files::INDEX,
    assets: admin_files::ASSETS,
};

pub const APP: Bundle = Bundle {
    asset_prefix: "/app/assets/",
    index: app_files::INDEX,
    assets: app_files::ASSETS,
};

pub const PREVIEW: Bundle = Bundle {
    asset_prefix: "/preview/assets/",
    index: preview_files::INDEX,
    assets: preview_files::ASSETS,
};

pub const SITE: Bundle = Bundle {
    asset_prefix: "/assets/",
    index: site_files::INDEX,
    assets: site_files::ASSETS,
};

const SITE_PAGES: &[&str] = &["/", "/legal"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Surface {
    Api,
    AdminApi,
    AdminPage,
    AppPage,
    SitePage,
    PreviewPage,
    Asset,
}

fn under(path: &str, root: &str) -> bool {
    path == root
        || path
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('/'))
}

pub fn surface(path: &str) -> Surface {
    if under(path, "/admin-api") {
        Surface::AdminApi
    } else if [
        ADMIN.asset_prefix,
        APP.asset_prefix,
        PREVIEW.asset_prefix,
        SITE.asset_prefix,
    ]
    .iter()
    .any(|prefix| path.starts_with(prefix))
    {
        Surface::Asset
    } else if under(path, "/admin") {
        Surface::AdminPage
    } else if under(path, "/app") {
        Surface::AppPage
    } else if under(path, "/preview") {
        Surface::PreviewPage
    } else if site_page(path) {
        Surface::SitePage
    } else {
        Surface::Api
    }
}

fn site_page(path: &str) -> bool {
    SITE_PAGES.contains(&path)
        || path.strip_prefix("/legal/").is_some_and(|id| {
            !id.is_empty()
                && id.len() <= 40
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte == b'-')
        })
}

impl Bundle {
    pub fn asset(&self, path: &str) -> Option<&'static Asset> {
        let name = path.strip_prefix(self.asset_prefix)?;
        self.assets.iter().find(|asset| asset.name == name)
    }

    fn respond(&self, path: &str) -> Response {
        if let Some(asset) = self.asset(path) {
            return ([(CONTENT_TYPE, asset.content_type)], asset.bytes).into_response();
        }
        if path.starts_with(self.asset_prefix) {
            return not_found();
        }
        ([(CONTENT_TYPE, "text/html; charset=utf-8")], self.index).into_response()
    }
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "Not found").into_response()
}

pub async fn serve(uri: Uri) -> Response {
    let path = uri.path();
    if path.starts_with(ADMIN.asset_prefix) || under(path, "/admin") {
        return ADMIN.respond(path);
    }
    if path.starts_with(APP.asset_prefix) || under(path, "/app") {
        return APP.respond(path);
    }
    if path.starts_with(PREVIEW.asset_prefix) || under(path, "/preview") {
        return PREVIEW.respond(path);
    }
    if path.starts_with(SITE.asset_prefix) || site_page(path) {
        return SITE.respond(path);
    }
    not_found()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_paths() {
        assert_eq!(surface("/v1/me"), Surface::Api);
        assert_eq!(surface("/administrator"), Surface::Api);
        assert_eq!(surface("/admin"), Surface::AdminPage);
        assert_eq!(surface("/admin/users/abc"), Surface::AdminPage);
        assert_eq!(surface("/admin-api/users"), Surface::AdminApi);
        assert_eq!(surface("/admin/api/users"), Surface::AdminPage);
        assert_eq!(surface("/admin/assets/index-abc.js"), Surface::Asset);
        assert_eq!(surface("/app"), Surface::AppPage);
        assert_eq!(surface("/app/"), Surface::AppPage);
        assert_eq!(surface("/application"), Surface::Api);
        assert_eq!(surface("/app/assets/index-abc.js"), Surface::Asset);
        assert_eq!(surface("/"), Surface::SitePage);
        assert_eq!(surface("/legal/privacy"), Surface::SitePage);
        assert_eq!(surface("/legal/../etc"), Surface::Api);
        assert_eq!(surface("/assets/site-abc.css"), Surface::Asset);
        assert_eq!(surface("/health"), Surface::Api);
        assert_eq!(surface("/preview/"), Surface::PreviewPage);
        assert_eq!(surface("/preview/assets/index-abc.js"), Surface::Asset);
        assert_eq!(surface("/previews"), Surface::Api);
    }

    #[test]
    fn serves_every_embedded_bundle() {
        for (bundle, marker) in [
            (&ADMIN, "/admin/assets/"),
            (&APP, "/app/assets/"),
            (&PREVIEW, "/preview/assets/"),
            (&SITE, "/assets/"),
        ] {
            assert!(bundle.index.contains(marker));
            for asset in bundle.assets {
                let path = format!("{}{}", bundle.asset_prefix, asset.name);
                assert!(bundle.asset(&path).is_some());
                assert!(!asset.bytes.is_empty());
            }
            assert!(bundle
                .asset(&format!("{}../../etc/passwd", bundle.asset_prefix))
                .is_none());
        }
    }
}
