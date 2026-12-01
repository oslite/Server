use super::Asset;

pub const INDEX: &str = include_str!("../../admin-dist/index.html");

pub const ASSETS: &[Asset] = &[
    Asset {
        name: "Poppins-Bold-4M5SIIEF.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../admin-dist/assets/Poppins-Bold-4M5SIIEF.ttf"),
    },
    Asset {
        name: "Poppins-Light-F7R3UQKD.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../admin-dist/assets/Poppins-Light-F7R3UQKD.ttf"),
    },
    Asset {
        name: "Poppins-Medium-5T3SSB34.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../admin-dist/assets/Poppins-Medium-5T3SSB34.ttf"),
    },
    Asset {
        name: "Poppins-Regular-245TSDOC.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../admin-dist/assets/Poppins-Regular-245TSDOC.ttf"),
    },
    Asset {
        name: "index-DULFRACQ.css",
        content_type: "text/css; charset=utf-8",
        bytes: include_bytes!("../../admin-dist/assets/index-DULFRACQ.css"),
    },
    Asset {
        name: "index-NFRKXVSW.js",
        content_type: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../admin-dist/assets/index-NFRKXVSW.js"),
    },
];
