/** 统一错误码（与 docs/PHASE1_DESIGN.md §5.1 保持一致） */
export type ErrorCode =
  | 'BAD_REQUEST'
  | 'INVALID_DEPLOY_SECRET'
  | 'TIMESTAMP_EXPIRED'
  | 'NONCE_REPLAYED'
  | 'DEVICE_NOT_FOUND'
  | 'INVALID_SIGNATURE'
  | 'DEVICE_REVOKED'
  | 'FORBIDDEN'
  | 'NOT_FOUND'
  | 'DEVICE_ALREADY_EXISTS'
  | 'INTERNAL_ERROR'
  | 'DB_UNAVAILABLE'
  | 'FILE_TOO_LARGE'
  | 'INVALID_TASK_STATE'
  | 'TASK_NOT_FOUND'
  | 'TASK_EXPIRED'
  | 'COS_ERROR';

const STATUS_BY_CODE: Record<ErrorCode, number> = {
  BAD_REQUEST: 400,
  INVALID_DEPLOY_SECRET: 401,
  TIMESTAMP_EXPIRED: 401,
  NONCE_REPLAYED: 401,
  DEVICE_NOT_FOUND: 401,
  INVALID_SIGNATURE: 401,
  DEVICE_REVOKED: 403,
  FORBIDDEN: 403,
  NOT_FOUND: 404,
  DEVICE_ALREADY_EXISTS: 409,
  INTERNAL_ERROR: 500,
  DB_UNAVAILABLE: 503,
  FILE_TOO_LARGE: 400,
  INVALID_TASK_STATE: 400,
  TASK_NOT_FOUND: 404,
  TASK_EXPIRED: 410,
  COS_ERROR: 502,
};

const DEFAULT_MESSAGE: Record<ErrorCode, string> = {
  BAD_REQUEST: 'Malformed request',
  INVALID_DEPLOY_SECRET: 'Invalid deploy secret',
  TIMESTAMP_EXPIRED: 'Timestamp outside allowed window',
  NONCE_REPLAYED: 'Nonce already used',
  DEVICE_NOT_FOUND: 'Device not registered',
  INVALID_SIGNATURE: 'Ed25519 signature verification failed',
  DEVICE_REVOKED: 'Device has been revoked',
  FORBIDDEN: 'Operation not permitted',
  NOT_FOUND: 'Resource not found',
  DEVICE_ALREADY_EXISTS: 'Device already exists',
  INTERNAL_ERROR: 'Internal server error',
  DB_UNAVAILABLE: 'Database unavailable',
  FILE_TOO_LARGE: 'File exceeds TRANSFER_MAX_FILE_SIZE',
  INVALID_TASK_STATE: 'Task state does not allow this operation',
  TASK_NOT_FOUND: 'Transfer task not found',
  TASK_EXPIRED: 'Transfer task has expired',
  COS_ERROR: 'COS operation failed',
};

export class ApiError extends Error {
  readonly code: ErrorCode;
  readonly statusCode: number;

  constructor(code: ErrorCode, message?: string, statusCode?: number) {
    super(message ?? DEFAULT_MESSAGE[code]);
    this.name = 'ApiError';
    this.code = code;
    this.statusCode = statusCode ?? STATUS_BY_CODE[code];
  }
}

export function errorBody(code: ErrorCode, message: string): {
  ok: false;
  error: { code: ErrorCode; message: string };
} {
  return { ok: false, error: { code, message } };
}
