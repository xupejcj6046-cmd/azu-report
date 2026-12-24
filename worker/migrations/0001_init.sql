-- 彙總：同一天、同一個指紋、同一種結果、同一組硬體只有一列，n 是次數。
-- 沒有 IP、沒有使用者、沒有任何固定編號的欄位。
CREATE TABLE agg (
  day TEXT NOT NULL,
  fingerprint TEXT NOT NULL,
  kind TEXT NOT NULL,
  app TEXT NOT NULL,
  version TEXT NOT NULL,
  code TEXT NOT NULL,
  location TEXT NOT NULL,
  os TEXT NOT NULL,
  cpu TEXT NOT NULL,
  gpu TEXT NOT NULL,
  ram TEXT NOT NULL,
  n INTEGER NOT NULL DEFAULT 1,
  PRIMARY KEY (day, fingerprint, kind, os, cpu, gpu, ram)
);
CREATE INDEX agg_day ON agg (day);
CREATE INDEX agg_fingerprint ON agg (fingerprint);

-- 樣本：每個指紋最多 20 份完整報告（只有固定格式欄位）。
CREATE TABLE samples (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  day TEXT NOT NULL,
  fingerprint TEXT NOT NULL,
  report TEXT NOT NULL
);
CREATE INDEX samples_fingerprint ON samples (fingerprint);
CREATE INDEX samples_day ON samples (day);
