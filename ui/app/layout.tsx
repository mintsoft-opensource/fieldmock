import './globals.css';
import type { Metadata } from 'next';

export const metadata: Metadata = {
  title: 'FieldMock',
  description: 'Modbus device simulator for any memory map',
};

export default function RootLayout({ children }: { children: React.ReactNode }) {
  return (
    <html lang="ko" suppressHydrationWarning>
      <body className="h-screen overflow-hidden">{children}</body>
    </html>
  );
}
