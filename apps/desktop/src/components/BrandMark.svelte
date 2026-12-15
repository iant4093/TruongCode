<!-- Shared TruongCode app icon (branding/app-icon.svg): slate squircle + white `</>` glyph.
     Inlined so the workbench ships no external assets and follows the shared brand palette. -->
<script module lang="ts">
  let nextBrandId = 0;
</script>

<script lang="ts">
  let { size = 28 }: { size?: number } = $props();
  const gradientId = `tc-brand-${(nextBrandId += 1)}`;
</script>

<svg
  class="brand-mark"
  width={size}
  height={size}
  viewBox="0 0 1024 1024"
  role="img"
  aria-label="TruongCode"
>
  <defs>
    <linearGradient
      id={gradientId}
      x1="512"
      y1="100"
      x2="512"
      y2="924"
      gradientUnits="userSpaceOnUse"
    >
      <stop offset="0%" stop-color="#20222B" />
      <stop offset="100%" stop-color="#1A1C27" />
    </linearGradient>
  </defs>
  <rect x="100" y="100" width="824" height="824" rx="185" fill={`url(#${gradientId})`} />
  <rect
    x="102"
    y="102"
    width="820"
    height="820"
    rx="183"
    fill="none"
    stroke="#FFFFFF"
    stroke-opacity="0.07"
    stroke-width="4"
  />
  <g
    fill="none"
    stroke="#FFFFFF"
    stroke-width="56"
    stroke-linecap="round"
    stroke-linejoin="round"
  >
    <path d="M392 344 L268 512 L392 680" />
    <path d="M632 344 L756 512 L632 680" />
    <path d="M546 332 L478 692" />
  </g>
</svg>

<style>
  .brand-mark {
    display: block;
    flex: none;
    filter: drop-shadow(0 3px 8px rgba(0, 0, 0, 0.35));
  }
</style>
