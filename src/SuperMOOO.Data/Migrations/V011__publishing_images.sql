-- Ảnh đơn/carousel dùng chung kho nội dung và publication Facebook/Instagram.
DROP INDEX IF EXISTS ix_pub_media_content;
ALTER TABLE pub_media_assets RENAME TO pub_media_assets_before_images;

CREATE TABLE pub_media_assets(
  id TEXT PRIMARY KEY,
  content_item_id TEXT NOT NULL REFERENCES pub_content_items(id) ON DELETE CASCADE,
  kind TEXT NOT NULL CHECK (kind IN ('Video','Image','Thumbnail','Subtitle')),
  stored_path TEXT NOT NULL,
  size_bytes INTEGER NOT NULL,
  sha256 TEXT NOT NULL,
  original_path TEXT NOT NULL);

INSERT INTO pub_media_assets(id,content_item_id,kind,stored_path,size_bytes,sha256,original_path)
SELECT id,content_item_id,kind,stored_path,size_bytes,sha256,original_path
FROM pub_media_assets_before_images;

DROP TABLE pub_media_assets_before_images;
CREATE INDEX ix_pub_media_content ON pub_media_assets(content_item_id);
