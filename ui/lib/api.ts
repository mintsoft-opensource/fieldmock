import { invoke } from '@tauri-apps/api/core';

export interface Info {
  workspace: string | null;
  executable: string;
  version: string;
}

export const call = <T>(method: string, params: object = {}) => invoke<T>('call', { method, params });
export const appInfo = () => invoke<Info>('app_info');
export const chooseWorkspace = () => invoke<string | null>('choose_workspace');
export const openSample = () => invoke<string>('open_sample');
