"use client";
import { useState } from "react";
import { usePathname } from "next/navigation";
import Link from "next/link";
import { ArrowUpRight, Menu, X } from "lucide-react";

export function Brand() {
  return (
    <Link className="brand" href="/" aria-label="FasterMP home">
      <svg viewBox="0 0 44 36" aria-hidden="true">
        <path
          fill="currentColor"
          d="M11 2h33l-7 8H8zm-4 12h26l-7 8H15l-5 12H0z"
        />
      </svg>
      Faster<span>MP</span>
    </Link>
  );
}

export function Header() {
  const path = usePathname();
  const [open, setOpen] = useState(false);
  return (
    <header
      onKeyDown={(e) => {
        if (e.key === "Escape") setOpen(false);
      }}
    >
      <nav
        className="wrap"
        aria-label="Main"
        onClick={(e) => {
          if (e.target.closest("a")) setOpen(false);
        }}
      >
        <Brand />
        <div className={"navlinks" + (open ? " show" : "")} id="navigation">
          {Object.entries({
            "/": "Home",
            "/servers": "Servers",
            "/docs": "Docs",
            "/#faq": "FAQ",
          }).map(([href, label]) => (
            <Link
              key={href}
              href={href}
              aria-current={
                path === href || (href === "/docs" && path.startsWith("/docs/"))
                  ? "page"
                  : undefined
              }
            >
              {label}
            </Link>
          ))}
        </div>
        <Link className="action compact" href="/docs">
          Get started <ArrowUpRight />
        </Link>
        <button
          className="menu"
          aria-label="Menu"
          aria-controls="navigation"
          aria-expanded={open}
          onClick={() => setOpen(!open)}
        >
          {open ? <X /> : <Menu />}
        </button>
      </nav>
    </header>
  );
}
