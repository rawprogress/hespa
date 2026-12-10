import { cn } from "@/lib/utils";

/**
 * Hespa brand mark: an Irukandji box jellyfish (translucent bell, four rhopalia and four
 * beaded tentacles). Monochrome via `currentColor`, so it follows light/dark themes.
 * Master artwork: `brand/hespa-mark.svg`.
 */
export function HespaMark({ className, title }: { className?: string; title?: string }) {
  return (
    <svg
      viewBox="0 0 32 32"
      fill="none"
      stroke="currentColor"
      strokeLinecap="round"
      strokeLinejoin="round"
      className={cn("h-6 w-6 shrink-0", className)}
      role={title ? "img" : undefined}
      aria-hidden={title ? undefined : true}
      aria-label={title}
    >
      <path d="M6.5 14.5V10Q6.5 2.5 16 2.5Q25.5 2.5 25.5 10V14.5Z" fill="currentColor" fillOpacity=".18" strokeWidth="1.8"/>
      <path d="M9.8 9.2Q10.2 6.2 13.4 5.5" strokeWidth="1.3" strokeOpacity=".9"/>
      <g strokeWidth="1.25">
        <path d="M8.4 14.5C8.4 14.8 8.4 15.8 8.5 16.4C8.5 17.0 8.6 17.6 8.5 18.2C8.5 18.9 8.4 19.5 8.2 20.1C8.0 20.8 7.7 21.4 7.5 22.0C7.3 22.6 7.0 23.2 6.9 23.9C6.8 24.5 6.9 25.1 7.1 25.8C7.2 26.4 7.6 27.0 7.9 27.6C8.1 28.2 8.5 29.2 8.6 29.5" strokeOpacity="1.0"/>
        <path d="M23.6 14.5C23.7 14.8 23.9 15.8 23.9 16.4C23.9 17.0 23.9 17.6 23.8 18.2C23.8 18.9 23.6 19.5 23.5 20.1C23.4 20.8 23.3 21.4 23.4 22.0C23.5 22.6 23.7 23.2 24.0 23.9C24.3 24.5 24.7 25.1 25.0 25.8C25.2 26.4 25.5 27.0 25.6 27.6C25.7 28.2 25.3 29.2 25.3 29.5" strokeOpacity="1.0"/>
        <path d="M13.2 14.5C13.2 14.7 13.1 15.4 13.0 15.9C12.9 16.3 12.6 16.8 12.5 17.2C12.5 17.7 12.4 18.2 12.4 18.6C12.4 19.1 12.6 19.5 12.8 20.0C12.9 20.5 13.2 20.9 13.3 21.4C13.4 21.8 13.5 22.3 13.4 22.8C13.2 23.2 12.9 23.7 12.6 24.1C12.2 24.6 11.6 25.3 11.4 25.5" strokeOpacity="0.9"/>
        <path d="M18.8 14.5C18.8 14.7 18.7 15.4 18.7 15.9C18.7 16.3 18.7 16.8 18.9 17.2C19.0 17.7 19.2 18.2 19.4 18.6C19.6 19.1 19.9 19.5 20.0 20.0C20.1 20.5 20.1 20.9 20.0 21.4C20.0 21.8 19.6 22.3 19.4 22.8C19.2 23.2 18.8 23.7 18.7 24.1C18.6 24.6 18.7 25.3 18.7 25.5" strokeOpacity="0.9"/>
      </g>
      <g fill="currentColor" stroke="none">
        <circle cx="8.5" cy="17.5" r="1.3"/>
        <circle cx="7.6" cy="21.7" r="1.2"/>
        <circle cx="7.0" cy="25.6" r="1.0"/>
        <circle cx="23.9" cy="17.5" r="1.3"/>
        <circle cx="23.4" cy="21.7" r="1.2"/>
        <circle cx="24.9" cy="25.6" r="1.0"/>
        <circle cx="12.5" cy="17.6" r="1.0"/>
        <circle cx="13.3" cy="21.3" r="0.9"/>
        <circle cx="19.0" cy="17.6" r="1.0"/>
        <circle cx="20.1" cy="21.3" r="0.9"/>
        <circle cx="10" cy="12.3" r=".85"/>
        <circle cx="14" cy="12.3" r=".85"/>
        <circle cx="18" cy="12.3" r=".85"/>
        <circle cx="22" cy="12.3" r=".85"/>
      </g>
    </svg>
  );
}
