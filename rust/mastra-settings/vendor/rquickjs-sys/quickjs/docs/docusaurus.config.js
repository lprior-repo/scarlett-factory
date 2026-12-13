const config = {
  title: 'QuickJS-NG',
  tagline: 'QuickJS, the Next Generation: a mighty JavaScript engine',
  favicon: 'img/favicon.ico',

  url: 'https://quickjs-ng.github.io',
  baseUrl: '/quickjs/',

  organizationName: 'quickjs-ng',
  projectName: 'quickjs',

  onBrokenLinks: 'throw',
  onBrokenMarkdownLinks: 'throw',

  i18n: {
    defaultLocale: 'en',
    locales: ['en'],
  },

  presets: [
    [
      'classic',
      ({
        docs: {
          routeBasePath: '/',
          sidebarPath: './sidebars.js',
          editUrl: 'https://github.com/quickjs-ng/quickjs/tree/master/docs/',
        },
        blog: false,
        theme: {
          customCss: './src/css/custom.css',
        },
      }),
    ],
  ],

  themeConfig:
    ({
      image: 'img/docusaurus-social-card.jpg',
      navbar: {
        title: 'QuickJS-NG',
        items: [
          {
            type: 'docSidebar',
            sidebarId: 'docsSidebar',
            position: 'left',
            label: 'Documentation',
          },
          {
            href: 'https://github.com/quickjs-ng/quickjs',
            label: 'GitHub',
            position: 'right',
          },
        ],
      },
      footer: {
        style: 'dark',
        links: [
          {
            title: 'Docs',
            items: [
            ],
          },
          {
            title: 'Community',
            items: [
              {
                label: 'GitHub Discussions',
                href: 'https://github.com/quickjs-ng/quickjs/discussions',
              },
              {
                label: 'Matrix',
                href: 'https://matrix.to/#/%23quickjs-ng%3Amatrix.org?via=matrix.org',
              },
            ],
          },
          {
            title: 'More',
            items: [
              {
                label: 'GitHub',
                href: 'https://github.com/quickjs-ng/quickjs',
              },
            ],
          },
        ],
        copyright: `Copyright © ${new Date().getFullYear()} QuickJS-NG project contributors.`,
      },
      prism: {
      },
    }),
};

export default config;
