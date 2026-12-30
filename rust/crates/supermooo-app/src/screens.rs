pub struct Screen {
    pub id: &'static str,
    pub title: &'static str,
    pub category: &'static str,
}

macro_rules! screen {
    ($id:literal, $title:literal, $category:literal) => {
        Screen {
            id: $id,
            title: $title,
            category: $category,
        }
    };
}

pub const SCREENS: &[Screen] = &[
    screen!("S00", "Tổng quan", "TỔNG QUAN"),
    screen!("S01", "Lồng tiếng video", "BIÊN TẬP & BIẾN ĐỔI VIDEO"),
    screen!("S02", "Biên tập phụ đề", "BIÊN TẬP & BIẾN ĐỔI VIDEO"),
    screen!("S03", "Video YouTube & Talkshow", "SÁNG TẠO NỘI DUNG"),
    screen!("S04", "Review & tóm tắt phim", "BIÊN TẬP & BIẾN ĐỔI VIDEO"),
    screen!("S05", "Phòng thu giọng", "SÁNG TẠO NỘI DUNG"),
    screen!("S25", "Nhạc AI & Playlist", "SÁNG TẠO NỘI DUNG"),
    screen!("S27", "Video karaoke", "SÁNG TẠO NỘI DUNG"),
    screen!("S28", "Sách nói", "SÁNG TẠO NỘI DUNG"),
    screen!("S06", "Reup Studio", "BIÊN TẬP & BIẾN ĐỔI VIDEO"),
    screen!("S17", "Dựng video (Timeline)", "BIÊN TẬP & BIẾN ĐỔI VIDEO"),
    screen!("S07", "Tự động A→Z", "QUY TRÌNH & DỮ LIỆU"),
    screen!("S08", "Reup tự động", "QUY TRÌNH & DỮ LIỆU"),
    screen!("S09", "Tải & quét video", "QUY TRÌNH & DỮ LIỆU"),
    screen!("S11", "Theo dõi & lắng nghe MXH", "QUY TRÌNH & DỮ LIỆU"),
    screen!("S26", "Phân tích viral", "QUY TRÌNH & DỮ LIỆU"),
    screen!(
        "S12",
        "Thư viện tham khảo & bình luận",
        "QUY TRÌNH & DỮ LIỆU"
    ),
    screen!("S13", "Công cụ media", "BIÊN TẬP & BIẾN ĐỔI VIDEO"),
    screen!("S14", "Đăng bài & lịch đăng", "PHÁT HÀNH & LIVESTREAM"),
    screen!("S21", "Kho thành phẩm", "PHÁT HÀNH & LIVESTREAM"),
    screen!("S22", "Chiến dịch đăng tự động", "PHÁT HÀNH & LIVESTREAM"),
    screen!("S23", "Tài khoản & kênh", "PHÁT HÀNH & LIVESTREAM"),
    screen!("S15", "Tác vụ", "PHÁT HÀNH & LIVESTREAM"),
    screen!("S18", "Video vẽ tay AI", "SÁNG TẠO NỘI DUNG"),
    screen!("S19", "Avatar khớp môi", "SÁNG TẠO NỘI DUNG"),
    screen!("S20", "Livestream bán hàng", "PHÁT HÀNH & LIVESTREAM"),
    screen!("S24", "Live tương tác", "PHÁT HÀNH & LIVESTREAM"),
    screen!("S16", "Cài đặt & hệ thống", "PHÁT HÀNH & LIVESTREAM"),
];

pub const CATEGORIES: &[&str] = &[
    "TỔNG QUAN",
    "SÁNG TẠO NỘI DUNG",
    "BIÊN TẬP & BIẾN ĐỔI VIDEO",
    "QUY TRÌNH & DỮ LIỆU",
    "PHÁT HÀNH & LIVESTREAM",
];

include!(concat!(env!("OUT_DIR"), "/help.rs"));
pub fn help(id: &str) -> &'static str {
    HELP.iter()
        .find(|(key, _)| *key == id)
        .map_or("Chưa có hướng dẫn cho màn này.", |(_, text)| *text)
}
