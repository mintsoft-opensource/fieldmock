import './globals.css';
import type { Metadata } from 'next';
import localFont from 'next/font/local';

const pretendard = localFont({ src: '../node_modules/pretendard/dist/web/variable/woff2/PretendardVariable.woff2', weight: '45 920', variable: '--font-pretendard', display: 'block' });

export const metadata: Metadata = {
  title: 'FieldMock',
  description: 'Modbus device simulator for any memory map',
};

export default function RootLayout({ children }: { children: React.ReactNode }) {
  return (
    <html lang="ko" className={`dark ${pretendard.variable}`} suppressHydrationWarning>
      <body className="h-screen overflow-hidden">{children}</body>
    </html>
  );
}
