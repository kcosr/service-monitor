const paths = {
  branch: "M6 3v12m3 3a3 3 0 1 1-6 0 3 3 0 0 1 6 0M21 6a3 3 0 1 1-6 0 3 3 0 0 1 6 0M18 9c0 6-4 9-9 9",
  clock: "M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0M12 6v6l4 2",
  files: "M13 2H5a1 1 0 0 0-1 1v18a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1V9l-7-7Zm0 0v7h7M8 13h8m-8 4h6",
  up: "M12 20V4m-6 6 6-6 6 6",
  down: "M12 4v16m-6-6 6 6 6-6",
  filters: "M3 7h3m6 0h9M3 17h9m6 0h3M12 7a3 3 0 1 1-6 0a3 3 0 1 1 6 0M18 17a3 3 0 1 1-6 0a3 3 0 1 1 6 0",
  all: "M4 6h3m4 0h9M4 12h3m4 0h9M4 18h3m4 0h9",
  ok: "M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0M7.5 12l3 3 6-6",
  warning: "M10.3 4.2a2 2 0 0 1 3.4 0L22 18.5a1.6 1.6 0 0 1-1.4 2.4H3.4A1.6 1.6 0 0 1 2 18.5ZM12 9v4m0 3.6v.1",
  critical: "M8 2h8l6 6v8l-6 6H8l-6-6V8ZM9 9l6 6m0-6-6 6",
  unknown: "M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0M9 9a3 3 0 1 1 4 2.8c-.9.4-1 1-1 1.8m0 3.2v.1",
  check: "M20.9 10a9 9 0 0 0-15-4.4L3.8 8M3.1 14a9 9 0 0 0 15 4.4l2.1-2.4M3.8 3v5h5M20.2 21v-5h-5",
  search: "M17.5 10.5a7 7 0 1 1-14 0 7 7 0 0 1 14 0ZM16 16l5 5",
  server: "M4 3h16q1 0 1 1v5q0 1-1 1H4q-1 0-1-1V4q0-1 1-1ZM4 14h16q1 0 1 1v5q0 1-1 1H4q-1 0-1-1v-5q0-1 1-1ZM7 6.5h1m-1 11h1",
  disk: "M5 5h14l3 9v4q0 1-1 1H3q-1 0-1-1v-4ZM2 14h20m-16 2.5h2",
  expand: "m9.5 6 6 6-6 6",
  close: "m6 6 12 12M6 18 18 6",
  exit: "M10 4H4v16h6m-1-8h12m-5-5 5 5-5 5",
};

export function Icon({ name, size = 16, spin = false }: {
  name: keyof typeof paths;
  size?: number;
  spin?: boolean;
}) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor"
      strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"
      className={spin ? "spin" : undefined}>
      <path d={paths[name]} />
    </svg>
  );
}

export function Brand() {
  return (
    <h1>
      <span className="beacon" aria-hidden="true" />
      Service Monitor
    </h1>
  );
}
