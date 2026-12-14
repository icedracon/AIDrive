import type { Metadata } from "next";
import "./globals.css";
import DropGuard from "./drop-guard";
import { earlyDropGuard } from "../lib/files.mjs";

export const metadata: Metadata = {
  title: "AIDrive — Your work, across every AI",
  description: "A workspace for files, project memory and AI handoffs.",
};

export default function RootLayout({ children }: Readonly<{ children: React.ReactNode }>) {
  return (
    <html lang="en">
      <head>
        <script dangerouslySetInnerHTML={{ __html: earlyDropGuard }} />
      </head>
      <body>
        <DropGuard />
        {children}
      </body>
    </html>
  );
}
