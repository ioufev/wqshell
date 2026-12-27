export default {
  label: "English",
  lang: "en",
  description:
    "SSH terminal, SFTP, server monitoring and Docker for macOS and Windows.",
  themeConfig: {
    nav: [
      {
        text: "Home",
        link: "/en/",
      },
      {
        text: "Guides",
        link: "/en/guide/",
      },
      {
        text: "Release notes",
        link: "/en/changelog",
      },
      {
        text: "Download",
        link: "/en/download",
      },
    ],
    sidebar: {
      "/en/guide/": [
        {
          text: "First steps",
          items: [
            {
              text: "Meet WqShell",
              link: "/en/guide/",
            },
            {
              text: "Install WqShell",
              link: "/en/guide/install",
            },
            {
              text: "Your first SSH connection",
              link: "/en/guide/connect",
            },
            {
              text: "Import connections",
              link: "/en/guide/import",
            },
            {
              text: "Privacy",
              link: "/en/guide/privacy",
            },
          ],
        },
        {
          text: "Terminal and hosts",
          items: [
            {
              text: "Organize hosts",
              link: "/en/guide/hosts",
            },
            {
              text: "Shared credentials",
              link: "/en/guide/keys",
            },
            {
              text: "Tabs and split terminals",
              link: "/en/guide/terminal",
            },
            {
              text: "Appearance and colors",
              link: "/en/guide/appearance",
            },
            {
              text: "Keyboard shortcuts",
              link: "/en/guide/shortcuts",
            },
            {
              text: "Shell integration",
              link: "/en/guide/shell",
            },
            {
              text: "Application and terminal proxies",
              link: "/en/guide/proxy",
            },
          ],
        },
        {
          text: "Files",
          items: [
            {
              text: "Remote files",
              link: "/en/guide/files",
            },
            {
              text: "Upload and download",
              link: "/en/guide/transfer",
            },
            {
              text: "Edit a remote file",
              link: "/en/guide/edit",
            },
          ],
        },
        {
          text: "Monitoring",
          items: [
            {
              text: "System overview",
              link: "/en/guide/monitor",
            },
            {
              text: "Inspect processes",
              link: "/en/guide/processes",
            },
            {
              text: "Ports and connections",
              link: "/en/guide/network",
            },
            {
              text: "Trace a route",
              link: "/en/guide/trace",
            },
          ],
        },
        {
          text: "Docker",
          items: [
            {
              text: "Containers and images",
              link: "/en/guide/docker",
            },
            {
              text: "Engine access",
              link: "/en/guide/docker-access",
            },
            {
              text: "Container files",
              link: "/en/guide/docker-files",
            },
            {
              text: "Read container logs",
              link: "/en/guide/docker-logs",
            },
            {
              text: "Compose projects",
              link: "/en/guide/compose",
            },
          ],
        },
        {
          text: "Forwarding",
          items: [
            {
              text: "Port forwarding",
              link: "/en/guide/forwarding",
            },
            {
              text: "Local and remote TCP",
              link: "/en/guide/tcp",
            },
            {
              text: "HTTP mapping",
              link: "/en/guide/http",
            },
            {
              text: "Dynamic SOCKS forwarding",
              link: "/en/guide/socks",
            },
          ],
        },
        {
          text: "Sync",
          items: [
            {
              text: "Sync connections",
              link: "/en/guide/sync",
            },
            {
              text: "GitHub Gist",
              link: "/en/guide/gist",
            },
            {
              text: "Google Drive",
              link: "/en/guide/drive",
            },
            {
              text: "WebDAV and Jianguoyun",
              link: "/en/guide/webdav",
            },
            {
              text: "S3-compatible storage",
              link: "/en/guide/s3",
            },
            {
              text: "Resolve sync issues",
              link: "/en/guide/sync-errors",
            },
          ],
        },
        {
          text: "Help",
          items: [
            {
              text: "Frequently asked questions",
              link: "/en/guide/faq",
            },
            {
              text: "Troubleshooting",
              link: "/en/guide/troubleshooting",
            },
            {
              text: "SSH and reconnection",
              link: "/en/guide/ssh-errors",
            },
            {
              text: "File transfer issues",
              link: "/en/guide/file-errors",
            },
            {
              text: "Monitoring and container issues",
              link: "/en/guide/monitor-errors",
            },
            {
              text: "Forwarding issues",
              link: "/en/guide/forward-errors",
            },
          ],
        },
      ],
    },
    footer: {
      message: "WqShell \u00b7 SSH client for macOS and Windows · <a href=\"/wqshell/en/guide/privacy.html\">Privacy</a>",
    },
  },
};
