use super::Asset;

pub const INDEX: &str = include_str!("../../site-dist/index.html");

pub const ASSETS: &[Asset] = &[
    Asset {
        name: "Poppins-Bold-4M5SIIEF.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../site-dist/assets/Poppins-Bold-4M5SIIEF.ttf"),
    },
    Asset {
        name: "Poppins-Medium-5T3SSB34.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../site-dist/assets/Poppins-Medium-5T3SSB34.ttf"),
    },
    Asset {
        name: "Poppins-Regular-245TSDOC.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../site-dist/assets/Poppins-Regular-245TSDOC.ttf"),
    },
    Asset {
        name: "index-T5SP7J7L.js",
        content_type: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../site-dist/assets/index-T5SP7J7L.js"),
    },
    Asset {
        name: "index-W2LSMGWB.css",
        content_type: "text/css; charset=utf-8",
        bytes: include_bytes!("../../site-dist/assets/index-W2LSMGWB.css"),
    },
];
