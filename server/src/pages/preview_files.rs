use super::Asset;

pub const INDEX: &str = include_str!("../../preview-dist/preview.html");

pub const ASSETS: &[Asset] = &[
    Asset {
        name: "KaTeX_AMS-Regular-CYEKBG2K.woff",
        content_type: "font/woff",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_AMS-Regular-CYEKBG2K.woff"),
    },
    Asset {
        name: "KaTeX_AMS-Regular-JKX5W2C4.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_AMS-Regular-JKX5W2C4.ttf"),
    },
    Asset {
        name: "KaTeX_AMS-Regular-U6PRYMIZ.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_AMS-Regular-U6PRYMIZ.woff2"),
    },
    Asset {
        name: "KaTeX_Caligraphic-Bold-5QL5CMTE.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Caligraphic-Bold-5QL5CMTE.woff2"),
    },
    Asset {
        name: "KaTeX_Caligraphic-Bold-WZ3QSGD3.woff",
        content_type: "font/woff",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Caligraphic-Bold-WZ3QSGD3.woff"),
    },
    Asset {
        name: "KaTeX_Caligraphic-Bold-ZTS3R3HK.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Caligraphic-Bold-ZTS3R3HK.ttf"),
    },
    Asset {
        name: "KaTeX_Caligraphic-Regular-3LKEU76G.woff",
        content_type: "font/woff",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Caligraphic-Regular-3LKEU76G.woff"),
    },
    Asset {
        name: "KaTeX_Caligraphic-Regular-A7XRTZ5Q.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Caligraphic-Regular-A7XRTZ5Q.ttf"),
    },
    Asset {
        name: "KaTeX_Caligraphic-Regular-KX5MEWCF.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Caligraphic-Regular-KX5MEWCF.woff2"),
    },
    Asset {
        name: "KaTeX_Fraktur-Bold-2QVFK6NQ.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Fraktur-Bold-2QVFK6NQ.woff2"),
    },
    Asset {
        name: "KaTeX_Fraktur-Bold-T4SWXBMT.woff",
        content_type: "font/woff",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Fraktur-Bold-T4SWXBMT.woff"),
    },
    Asset {
        name: "KaTeX_Fraktur-Bold-WGHVTYOR.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Fraktur-Bold-WGHVTYOR.ttf"),
    },
    Asset {
        name: "KaTeX_Fraktur-Regular-2PEIFJSJ.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Fraktur-Regular-2PEIFJSJ.woff2"),
    },
    Asset {
        name: "KaTeX_Fraktur-Regular-5U4OPH2X.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Fraktur-Regular-5U4OPH2X.ttf"),
    },
    Asset {
        name: "KaTeX_Fraktur-Regular-PQMHCIK6.woff",
        content_type: "font/woff",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Fraktur-Regular-PQMHCIK6.woff"),
    },
    Asset {
        name: "KaTeX_Main-Bold-2GA4IZIN.woff",
        content_type: "font/woff",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Main-Bold-2GA4IZIN.woff"),
    },
    Asset {
        name: "KaTeX_Main-Bold-W5FBVCZM.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Main-Bold-W5FBVCZM.ttf"),
    },
    Asset {
        name: "KaTeX_Main-Bold-YP5VVQRP.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Main-Bold-YP5VVQRP.woff2"),
    },
    Asset {
        name: "KaTeX_Main-BoldItalic-4P4C7HJH.woff",
        content_type: "font/woff",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Main-BoldItalic-4P4C7HJH.woff"),
    },
    Asset {
        name: "KaTeX_Main-BoldItalic-N4V3DX7S.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Main-BoldItalic-N4V3DX7S.woff2"),
    },
    Asset {
        name: "KaTeX_Main-BoldItalic-ODMLBJJQ.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Main-BoldItalic-ODMLBJJQ.ttf"),
    },
    Asset {
        name: "KaTeX_Main-Italic-I43T2HSR.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Main-Italic-I43T2HSR.ttf"),
    },
    Asset {
        name: "KaTeX_Main-Italic-RELBIK7M.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Main-Italic-RELBIK7M.woff2"),
    },
    Asset {
        name: "KaTeX_Main-Italic-SASNQFN2.woff",
        content_type: "font/woff",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Main-Italic-SASNQFN2.woff"),
    },
    Asset {
        name: "KaTeX_Main-Regular-ARRPAO67.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Main-Regular-ARRPAO67.woff2"),
    },
    Asset {
        name: "KaTeX_Main-Regular-P5I74A2A.woff",
        content_type: "font/woff",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Main-Regular-P5I74A2A.woff"),
    },
    Asset {
        name: "KaTeX_Main-Regular-W74P5G27.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Main-Regular-W74P5G27.ttf"),
    },
    Asset {
        name: "KaTeX_Math-BoldItalic-6EBV3DK5.woff",
        content_type: "font/woff",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Math-BoldItalic-6EBV3DK5.woff"),
    },
    Asset {
        name: "KaTeX_Math-BoldItalic-K4WTGH3J.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Math-BoldItalic-K4WTGH3J.woff2"),
    },
    Asset {
        name: "KaTeX_Math-BoldItalic-VB447A4D.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Math-BoldItalic-VB447A4D.ttf"),
    },
    Asset {
        name: "KaTeX_Math-Italic-6KGCHLFN.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Math-Italic-6KGCHLFN.woff2"),
    },
    Asset {
        name: "KaTeX_Math-Italic-KKK3USB2.woff",
        content_type: "font/woff",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Math-Italic-KKK3USB2.woff"),
    },
    Asset {
        name: "KaTeX_Math-Italic-SON4MRCA.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Math-Italic-SON4MRCA.ttf"),
    },
    Asset {
        name: "KaTeX_SansSerif-Bold-RRNVJFFW.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_SansSerif-Bold-RRNVJFFW.woff2"),
    },
    Asset {
        name: "KaTeX_SansSerif-Bold-STQ6RXC7.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_SansSerif-Bold-STQ6RXC7.ttf"),
    },
    Asset {
        name: "KaTeX_SansSerif-Bold-X5M5EMOD.woff",
        content_type: "font/woff",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_SansSerif-Bold-X5M5EMOD.woff"),
    },
    Asset {
        name: "KaTeX_SansSerif-Italic-HMPFTM52.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_SansSerif-Italic-HMPFTM52.woff2"),
    },
    Asset {
        name: "KaTeX_SansSerif-Italic-PSN4QKYX.woff",
        content_type: "font/woff",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_SansSerif-Italic-PSN4QKYX.woff"),
    },
    Asset {
        name: "KaTeX_SansSerif-Italic-WTBAZBGY.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_SansSerif-Italic-WTBAZBGY.ttf"),
    },
    Asset {
        name: "KaTeX_SansSerif-Regular-2TL3USAE.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_SansSerif-Regular-2TL3USAE.ttf"),
    },
    Asset {
        name: "KaTeX_SansSerif-Regular-OQCII6EP.woff",
        content_type: "font/woff",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_SansSerif-Regular-OQCII6EP.woff"),
    },
    Asset {
        name: "KaTeX_SansSerif-Regular-XIQ62X4E.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_SansSerif-Regular-XIQ62X4E.woff2"),
    },
    Asset {
        name: "KaTeX_Script-Regular-72OLXYNA.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Script-Regular-72OLXYNA.ttf"),
    },
    Asset {
        name: "KaTeX_Script-Regular-A5IFOEBS.woff",
        content_type: "font/woff",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Script-Regular-A5IFOEBS.woff"),
    },
    Asset {
        name: "KaTeX_Script-Regular-APUWIHLP.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Script-Regular-APUWIHLP.woff2"),
    },
    Asset {
        name: "KaTeX_Size1-Regular-4HRHTS65.woff",
        content_type: "font/woff",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Size1-Regular-4HRHTS65.woff"),
    },
    Asset {
        name: "KaTeX_Size1-Regular-5LRUTBFT.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Size1-Regular-5LRUTBFT.woff2"),
    },
    Asset {
        name: "KaTeX_Size1-Regular-7K6AASVL.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Size1-Regular-7K6AASVL.ttf"),
    },
    Asset {
        name: "KaTeX_Size2-Regular-222HN3GT.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Size2-Regular-222HN3GT.ttf"),
    },
    Asset {
        name: "KaTeX_Size2-Regular-K5ZHAIS6.woff",
        content_type: "font/woff",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Size2-Regular-K5ZHAIS6.woff"),
    },
    Asset {
        name: "KaTeX_Size2-Regular-LELKET5D.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Size2-Regular-LELKET5D.woff2"),
    },
    Asset {
        name: "KaTeX_Size3-Regular-TLFPAHDE.woff",
        content_type: "font/woff",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Size3-Regular-TLFPAHDE.woff"),
    },
    Asset {
        name: "KaTeX_Size3-Regular-UFCO6WCA.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Size3-Regular-UFCO6WCA.ttf"),
    },
    Asset {
        name: "KaTeX_Size3-Regular-WQRQ47UD.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Size3-Regular-WQRQ47UD.woff2"),
    },
    Asset {
        name: "KaTeX_Size4-Regular-7PGNVPQK.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Size4-Regular-7PGNVPQK.ttf"),
    },
    Asset {
        name: "KaTeX_Size4-Regular-CDMV7U5C.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Size4-Regular-CDMV7U5C.woff2"),
    },
    Asset {
        name: "KaTeX_Size4-Regular-PKMWZHNC.woff",
        content_type: "font/woff",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Size4-Regular-PKMWZHNC.woff"),
    },
    Asset {
        name: "KaTeX_Typewriter-Regular-3F5K6SQ6.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Typewriter-Regular-3F5K6SQ6.ttf"),
    },
    Asset {
        name: "KaTeX_Typewriter-Regular-MJMFSK64.woff",
        content_type: "font/woff",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Typewriter-Regular-MJMFSK64.woff"),
    },
    Asset {
        name: "KaTeX_Typewriter-Regular-VBYJ4NRC.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../preview-dist/assets/KaTeX_Typewriter-Regular-VBYJ4NRC.woff2"),
    },
    Asset {
        name: "Poppins-Bold-4M5SIIEF.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/Poppins-Bold-4M5SIIEF.ttf"),
    },
    Asset {
        name: "Poppins-Light-F7R3UQKD.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/Poppins-Light-F7R3UQKD.ttf"),
    },
    Asset {
        name: "Poppins-Medium-5T3SSB34.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/Poppins-Medium-5T3SSB34.ttf"),
    },
    Asset {
        name: "Poppins-Regular-245TSDOC.ttf",
        content_type: "font/ttf",
        bytes: include_bytes!("../../preview-dist/assets/Poppins-Regular-245TSDOC.ttf"),
    },
    Asset {
        name: "index-2PTJOSYA.js",
        content_type: "text/javascript; charset=utf-8",
        bytes: include_bytes!("../../preview-dist/assets/index-2PTJOSYA.js"),
    },
    Asset {
        name: "index-BIN7O376.css",
        content_type: "text/css; charset=utf-8",
        bytes: include_bytes!("../../preview-dist/assets/index-BIN7O376.css"),
    },
];
