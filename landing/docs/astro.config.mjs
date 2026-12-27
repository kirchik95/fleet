import starlight from '@astrojs/starlight';
import { defineConfig, passthroughImageService } from 'astro/config';
import { base, groups, repository } from './pages.mjs';

const item = ({ label: [label, ru], ...rest }) => ({ label, translations: { ru }, ...rest });

export default defineConfig({
  site: 'https://kirchik95.github.io',
  base,
  outDir: '../../dist/landing/docs',
  // import.mjs prepares the screenshots.
  image: { service: passthroughImageService() },
  integrations: [
    starlight({
      title: 'Fleet',
      defaultLocale: 'root',
      locales: { root: { label: 'English', lang: 'en' }, ru: { label: 'Русский', lang: 'ru' } },
      head: Object.entries({
        'og:image': 'https://kirchik95.github.io/fleet/social.png',
        'og:image:width': '1200',
        'og:image:height': '630',
        'og:image:alt': 'Code on Mac. Build on Linux. A laptop, a Linux PC and a Mac mini connected over SSH.',
      }).map(([property, content]) => ({ tag: 'meta', attrs: { property, content } })),
      social: [{ icon: 'github', label: 'GitHub', href: repository }],
      customCss: ['./src/docs.css'],
      components: { SiteTitle: './src/SiteTitle.astro' },
      // GitHub Pages serves only the 404 page of the site root.
      disable404Route: true,
      expressiveCode: { shiki: { langAlias: { sshconfig: 'ssh-config' } } },
      sidebar: groups.map(({ label, pages }) => item({
        label,
        items: pages.map(({ slug, label }) => item({ label, slug })),
      })),
    }),
  ],
});
