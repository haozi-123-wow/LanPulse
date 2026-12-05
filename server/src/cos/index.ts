import type { AppConfig } from '../config.js';
import { MockCosProvider } from './mock.js';
import { RealCosProvider } from './real.js';
import type { CosProvider } from './types.js';

export function createCosProvider(config: AppConfig): CosProvider {
  if (config.cos.provider === 'mock') {
    return new MockCosProvider(
      config.cos.mockBaseUrl || `http://127.0.0.1:${config.port}`,
    );
  }
  return new RealCosProvider(config);
}

export type { CosProvider } from './types.js';
export { MockCosProvider } from './mock.js';
export { RealCosProvider } from './real.js';
