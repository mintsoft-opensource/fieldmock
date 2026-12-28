import path from 'node:path';
import type { NextConfig } from 'next';

const config: NextConfig = {
  output: 'export',
  images: { unoptimized: true },
  devIndicators: false,
  turbopack: { root: path.resolve(import.meta.dirname) },
};

export default config;
