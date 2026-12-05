-- LanPulse Phase 1 schema（严格兼容 MySQL 5.7）
-- 使用方式：npm run migrate （读取 MYSQL_* 环境变量执行本脚本）

CREATE DATABASE IF NOT EXISTS `lanpulse`
  DEFAULT CHARACTER SET utf8mb4
  DEFAULT COLLATE utf8mb4_unicode_ci;

USE `lanpulse`;

-- 1. 元数据表（按 group_id 维护单调递增的 roster_version）
CREATE TABLE IF NOT EXISTS `meta` (
  `meta_key` VARCHAR(64) NOT NULL,
  `meta_value` VARCHAR(255) NOT NULL,
  `updated_at` BIGINT UNSIGNED NOT NULL,
  PRIMARY KEY (`meta_key`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

-- 2. 设备表
CREATE TABLE IF NOT EXISTS `devices` (
  `device_id` VARCHAR(64) NOT NULL,
  `group_id` VARCHAR(64) NOT NULL DEFAULT 'default',
  `name` VARCHAR(128) NOT NULL,
  `platform` VARCHAR(16) NOT NULL,
  `pubkey` VARCHAR(128) NOT NULL,
  `cert_fp` VARCHAR(128) DEFAULT NULL,
  `capabilities` JSON NOT NULL,
  `lan_endpoints` JSON DEFAULT NULL,
  `status` VARCHAR(16) NOT NULL DEFAULT 'active',
  `created_at` BIGINT UNSIGNED NOT NULL,
  `last_seen_at` BIGINT UNSIGNED NOT NULL,
  `revoked_at` BIGINT UNSIGNED DEFAULT NULL,
  `revoked_by` VARCHAR(64) DEFAULT NULL,
  PRIMARY KEY (`device_id`),
  KEY `idx_devices_group_status` (`group_id`, `status`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

-- 3. COS 中转任务表（Phase 2 直接复用，避免二次迁移）
CREATE TABLE IF NOT EXISTS `transfer_tasks` (
  `task_id` VARCHAR(64) NOT NULL,
  `group_id` VARCHAR(64) NOT NULL,
  `from_device_id` VARCHAR(64) NOT NULL,
  `to_device_id` VARCHAR(64) NOT NULL,
  `file_name` VARCHAR(255) NOT NULL,
  `file_size` BIGINT UNSIGNED NOT NULL,
  `file_sha256` CHAR(64) NOT NULL,
  `cos_key` VARCHAR(512) NOT NULL,
  `upload_mode` VARCHAR(16) NOT NULL,
  `cos_upload_id` VARCHAR(255) DEFAULT NULL,
  `chunk_size` INT UNSIGNED DEFAULT NULL,
  `total_parts` INT UNSIGNED DEFAULT NULL,
  `status` VARCHAR(16) NOT NULL,
  `created_at` BIGINT UNSIGNED NOT NULL,
  `expires_at` BIGINT UNSIGNED NOT NULL,
  PRIMARY KEY (`task_id`),
  KEY `idx_tasks_to_status` (`to_device_id`, `status`),
  KEY `idx_tasks_group_status` (`group_id`, `status`),
  KEY `idx_tasks_expires_at` (`expires_at`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
