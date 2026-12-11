-- Phase 4 消息表（P2）：群聊 / 1v1 私聊统一存储，seq 全局单调递增。
-- 严格兼容 MySQL 5.7。

CREATE TABLE IF NOT EXISTS `messages` (
  `seq`             BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
  `msg_id`          VARCHAR(64) NOT NULL,
  `group_id`        VARCHAR(64) NOT NULL,
  `conversation_id` VARCHAR(160) NOT NULL,
  `from_device_id`  VARCHAR(64) NOT NULL,
  `to_device_id`    VARCHAR(64) NOT NULL,
  `kind`            VARCHAR(16) NOT NULL,
  `content`         TEXT NOT NULL,
  `url`             VARCHAR(4096) DEFAULT NULL,
  `title`           VARCHAR(255) DEFAULT NULL,
  `open_action`     TINYINT(1) NOT NULL DEFAULT 0,
  `task_id`         VARCHAR(64) DEFAULT NULL,
  `meta_json`       TEXT DEFAULT NULL,
  `created_at`      BIGINT UNSIGNED NOT NULL,
  PRIMARY KEY (`seq`),
  UNIQUE KEY `uk_messages_msg_id` (`msg_id`),
  KEY `idx_messages_group_seq` (`group_id`, `seq`),
  KEY `idx_messages_conv_seq` (`conversation_id`, `seq`),
  KEY `idx_messages_created` (`created_at`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
