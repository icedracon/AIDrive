"use client";

import { useEffect } from "react";
import { guardFileDrops } from "../lib/files.mjs";

// Mounted once by the root layout, so no page lets a dropped file replace the app.
export default function DropGuard() {
  useEffect(() => guardFileDrops(window), []);
  return null;
}
