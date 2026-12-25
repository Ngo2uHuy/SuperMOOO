-- Học từ số liệu kênh: thêm metric YouTube Analytics (% xem trung bình, người đăng ký mới) và bảng bài học.
-- SQLite không sửa được CHECK nên dựng lại pub_metric_definitions để nhận đơn vị 'percent' (không bảng nào tham chiếu bảng này).
CREATE TABLE pub_metric_definitions_new(
  platform TEXT NOT NULL,
  key TEXT NOT NULL,
  scope TEXT NOT NULL CHECK (scope IN ('Post','Channel')),
  display_name TEXT NOT NULL,
  unit TEXT NOT NULL CHECK (unit IN ('count','ms','seconds','minutes','percent')),
  description TEXT NOT NULL,
  source_endpoint TEXT NOT NULL,
  required_scope TEXT,
  aggregation TEXT NOT NULL DEFAULT 'Sum' CHECK (aggregation IN ('Sum','Mean','None')),
  verified INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (platform, key));

-- Danh sách metric đọc theo rowid: chép YouTube trước, chèn metric mới, rồi các nền tảng khác để metric mới nằm cạnh metric YouTube cũ.
INSERT INTO pub_metric_definitions_new(platform, key, scope, display_name, unit, description, source_endpoint, required_scope, aggregation, verified)
SELECT platform, key, scope, display_name, unit, description, source_endpoint, required_scope, aggregation, verified
FROM pub_metric_definitions WHERE platform = 'YouTube' ORDER BY rowid;

INSERT INTO pub_metric_definitions_new(platform, key, scope, display_name, unit, description, source_endpoint, required_scope, aggregation, verified) VALUES
('YouTube','avg_view_percentage','Post','Tỷ lệ xem trung bình (%)','percent','averageViewPercentage của YouTube Analytics API: phần trăm trung bình thời lượng video được xem mỗi lượt phát, trọn đời bài.','GET youtubeanalytics.googleapis.com/v2/reports?filters=video==ID','https://www.googleapis.com/auth/yt-analytics.readonly','Mean',0),
('YouTube','subscribers_gained','Post','Người đăng ký mới từ video','count','subscribersGained của YouTube Analytics API lọc theo video: chỉ tính lượt đăng ký từ trang xem của video đó, trọn đời bài.','GET youtubeanalytics.googleapis.com/v2/reports?filters=video==ID','https://www.googleapis.com/auth/yt-analytics.readonly','Sum',0);

INSERT INTO pub_metric_definitions_new(platform, key, scope, display_name, unit, description, source_endpoint, required_scope, aggregation, verified)
SELECT platform, key, scope, display_name, unit, description, source_endpoint, required_scope, aggregation, verified
FROM pub_metric_definitions WHERE platform <> 'YouTube' ORDER BY rowid;

DROP TABLE pub_metric_definitions;
ALTER TABLE pub_metric_definitions_new RENAME TO pub_metric_definitions;

-- Bài học theo kênh: Proposed (do phân tích tạo) → Approved/Rejected (người dùng). Chỉ Approved được đưa vào prompt.
CREATE TABLE pub_channel_lessons(
  id TEXT PRIMARY KEY,
  destination_id TEXT NOT NULL REFERENCES pub_destinations(id) ON DELETE CASCADE,
  text TEXT NOT NULL,
  evidence TEXT NOT NULL DEFAULT '',
  status TEXT NOT NULL CHECK (status IN ('Proposed','Approved','Rejected')),
  sample_count INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL);
CREATE INDEX ix_pub_channel_lessons_destination ON pub_channel_lessons(destination_id, status);
