import { readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import mysql from 'mysql2/promise';
import { loadConfig } from '../src/config.js';

const here = path.dirname(fileURLToPath(import.meta.url));
const sqlPath = path.resolve(here, '../sql/001_init.sql');

async function main(): Promise<void> {
  const config = loadConfig();
  const template = await readFile(sqlPath, 'utf8');

  // 建库前 database 可能尚不存在，因此连接时不指定 database
  const conn = await mysql.createConnection({
    host: config.mysql.host,
    port: config.mysql.port,
    user: config.mysql.user,
    password: config.mysql.password,
    multipleStatements: true,
    charset: 'utf8mb4_unicode_ci',
  });

  try {
    // 允许通过 MYSQL_DATABASE 覆盖库名：替换脚本中固定的 `lanpulse`
    const dbName = config.mysql.database.replace(/`/g, '``');
    const sql = template.split('`lanpulse`').join(`\`${dbName}\``);
    await conn.query(sql);
    console.log(`[migrate] 已对库 \`${config.mysql.database}\` 执行 ${path.basename(sqlPath)}`);
  } finally {
    await conn.end();
  }
}

main().catch((err) => {
  console.error('[migrate] 失败:', err);
  process.exitCode = 1;
});
