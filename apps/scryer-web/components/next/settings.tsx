import { Link } from "react-router";

// The demo groups the existing settings in plain words and links into the
// current screens; the screens themselves are redesigned after approval.
const GROUPS = [
  {
    title: "Downloads and quality",
    blurb: "How good downloads should be, and when to upgrade.",
    links: [
      ["Quality", "/settings/quality-profiles"],
      ["Waiting for better releases", "/settings/delay-profiles"],
      ["Searching", "/settings/acquisition"],
    ],
  },
  {
    title: "Where files go",
    blurb: "Folders, file names, and what happens after a download.",
    links: [
      ["Libraries and naming", "/settings/general"],
      ["After download", "/settings/post-processing"],
    ],
  },
  {
    title: "Sources",
    blurb: "Where Scryer looks, and what downloads for it.",
    links: [
      ["Indexers", "/settings/indexers"],
      ["Download client", "/settings/download-clients"],
      ["Proxies", "/settings/proxies"],
    ],
  },
  {
    title: "Cleanup",
    blurb: "What gets removed, and when.",
    links: [
      ["Rules", "/automation/rules"],
      ["Recycle bin", "/system/recycle-bin"],
    ],
  },
  {
    title: "Subtitles",
    blurb: "Languages and where subtitles come from.",
    links: [["Subtitles", "/settings/subtitles"]],
  },
  {
    title: "Watchlists and requests",
    blurb: "Lists that add titles for you.",
    links: [
      ["Lists", "/lists"],
      ["Request rules", "/automation/rules/request"],
    ],
  },
  {
    title: "Notifications and media server",
    blurb: "Who hears about new arrivals.",
    links: [
      ["Notifications", "/settings/notifications"],
      ["Media server", "/settings/media-servers"],
    ],
  },
  {
    title: "Advanced",
    blurb: "Plugins, scripts, security, backups and logs.",
    links: [
      ["Plugins", "/settings/plugins"],
      ["Scripts", "/settings/scripts"],
      ["Security", "/settings/security"],
      ["Backups", "/settings/backups"],
      ["System", "/system"],
    ],
  },
] as const;

export function NextSettings() {
  return (
    <main className="nx-page">
      <h1>Settings</h1>
      <p style={{ color: "var(--muted)", marginTop: 8 }}>
        Grouped by what they do. In the preview, each link opens the current settings screen.
      </p>
      <div className="nx-settings">
        {GROUPS.map((group) => (
          <section key={group.title}>
            <h3>{group.title}</h3>
            <p>{group.blurb}</p>
            <ul>
              {group.links.map(([label, to]) => (
                <li key={to}>
                  <Link className="nx-link" to={to}>
                    {label}
                  </Link>
                </li>
              ))}
            </ul>
          </section>
        ))}
      </div>
    </main>
  );
}
