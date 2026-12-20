import type { Metadata } from "next";
import { headers } from "next/headers";
import localFont from "next/font/local";
import { getDirection } from "@/lib/rtl";
import "./globals.css";
import { SWRProvider } from "@/components/providers/SWRProvider";
import { NetworkGuardProvider } from "@/components/providers/NetworkGuardProvider";
import { DemoModeProvider } from "@/components/providers/DemoModeProvider";
import { OnboardingWalkthrough } from "@/components/onboarding/OnboardingWalkthrough";
import { ToastProvider, SkipLink, LiveRegionProvider } from "@/components/ui";
import { WalletProvider, ThemeProvider } from "@/lib/context";

const SITE_DESCRIPTION =
  "PrediFi is a decentralized prediction market protocol built on the Stellar network with Soroban smart contracts.";

// Vendored so builds and screenshots do not depend on a Google Fonts fetch.
// The bytes are pinned in public/fonts and covered by the visual baselines.
const dmMono = localFont({
  src: [
    {
      path: "../public/fonts/DMMono-Light.ttf",
      weight: "300",
      style: "normal",
    },
    {
      path: "../public/fonts/DMMono-Regular.ttf",
      weight: "400",
      style: "normal",
    },
    {
      path: "../public/fonts/DMMono-Medium.ttf",
      weight: "500",
      style: "normal",
    },
  ],
  variable: "--font-dm-mono",
  display: "swap",
  preload: true,
  fallback: ["monospace"],
});

export const metadata: Metadata = {
  title: {
    default: "Predifi | Web3 Prediction Markets",
    template: "%s | Predifi",
  },
  description: SITE_DESCRIPTION,
  keywords: [
    "decentralized prediction",
    "predifi",
    "payment",
    "protocol",
    "automated rewards",
    "trustless",
    "Web3 payment",
    "betting",
    "crowd funding",
    "stellar",
    "prediction",
    "crypto payment",
  ],
  openGraph: {
    title: "Predifi - Decentralized prediction protocol built on the Stellar",
    description: SITE_DESCRIPTION,
    url: "https://predifi.app",
    siteName: "PrediFi",
    images: [
      {
        url: "https://predifi.app/logo.jpeg",
        width: 1200,
        height: 630,
        alt: "predifi - Decentralized prediction protocol built on the Stellar",
      },
    ],
    locale: "en_US",
    type: "website",
  },
  twitter: {
    card: "summary_large_image",
    title: "Predifi - Decentralized prediction protocol built on the Stellar",
    description: SITE_DESCRIPTION,
    images: ["https://predifi.app/logo.jpeg"],
    creator: "@nevoapp",
  },
};

// Nonces are generated per request; a statically cached shell cannot use them.
export const dynamic = "force-dynamic";

export default async function RootLayout({
  children,
}: Readonly<{
  children: React.ReactNode;
}>) {
  const nonce = (await headers()).get("x-nonce") ?? undefined;
  // Read the locale the middleware or a cookie resolved for this request.
  // Falls back to "en" (LTR) so the default experience is unchanged.
  const locale = (await headers()).get("x-locale") ?? "en";
  const dir = getDirection(locale);
  return (
    <html lang={locale} dir={dir}>
      <head>
        {/* Preload critical hero images to improve LCP */}
        <link rel="preload" as="image" href="/swirl-pattern.webp" />
        <link rel="preload" as="image" href="/gradient.webp" />

        {/* Inline minimal critical CSS for hero to paint immediately */}
        <style nonce={nonce}>{`.hero-critical{min-height:calc(100vh - 40px);display:flex;flex-direction:column;align-items:center;text-align:center}`}</style>
      </head>
      <body className={`antialiased text-sm ${dmMono.variable}`}>
        {/* First tab stop: lets keyboard users bypass the nav (WCAG 2.4.1) */}
        <SkipLink />
        <SWRProvider>
          <WalletProvider>
            <ThemeProvider>
              <NetworkGuardProvider>
                <LiveRegionProvider>
                  <DemoModeProvider>
                    <ToastProvider>{children}</ToastProvider>
                    {/* First-visit walkthrough: sample data only, never
                        requests a wallet connection or signs anything. */}
                    <OnboardingWalkthrough />
                  </DemoModeProvider>
                </LiveRegionProvider>
              </NetworkGuardProvider>
            </ThemeProvider>
          </WalletProvider>
        </SWRProvider>
      </body>
    </html>
  );
}
