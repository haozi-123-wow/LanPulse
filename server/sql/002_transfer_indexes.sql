-- LanPulse Phase 2 schema（兼容 MySQL 5.7）
-- 在 001_init.sql 的 transfer_tasks 上补充完成时间与发送方索引。

ALTER TABLE `transfer_tasks`
  ADD COLUMN `completed_at` BIGINT UNSIGNED DEFAULT NULL AFTER `expires_at`,
  ADD KEY `idx_tasks_from_status` (`from_device_id`, `status`);
