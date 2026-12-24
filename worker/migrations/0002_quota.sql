-- 每天的收件計數（一列一天）。上限只看這一列，不用每份報告都把 agg 加總一次。
CREATE TABLE quota (
  day TEXT PRIMARY KEY,
  n INTEGER NOT NULL
);
