-- YouTube đa ngôn ngữ: ngôn ngữ mặc định, bản dịch tiêu đề/mô tả, thumbnail, phụ đề theo ngôn ngữ, bình luận đầu (đều tuỳ chọn).
ALTER TABLE pub_publications ADD COLUMN default_language TEXT;
ALTER TABLE pub_publications ADD COLUMN localizations_json TEXT;
ALTER TABLE pub_publications ADD COLUMN thumbnail_path TEXT;
ALTER TABLE pub_publications ADD COLUMN subtitles_json TEXT;
ALTER TABLE pub_publications ADD COLUMN first_comment TEXT;
