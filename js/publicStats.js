(function () {
    const DOWNLOADS_CACHE_PREFIX = 'aurum-public-release-downloads:';
    const DOWNLOADS_CACHE_TTL_MS = 15 * 60 * 1000;
    const RELEASES_API = 'https://api.github.com/repos/';

    function readDownloadsCache(storage, key) {
        try {
            const raw = storage.getItem(key);
            if (!raw) return null;
            const cached = JSON.parse(raw);
            if (!cached || !Number.isSafeInteger(cached.value) || cached.value < 0
                || !Number.isFinite(cached.savedAt)) return null;
            return cached;
        } catch (error) {
            console.warn('No se pudo leer la caché local de descargas de GitHub:', error);
            return null;
        }
    }

    async function getReleaseDownloads({ repo = 'Dulciiss/aurum-accounts', fetchImpl = fetch,
        storage = localStorage, now = Date.now } = {}) {
        if (typeof repo !== 'string' || !/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(repo)) {
            throw new TypeError('El repositorio de GitHub debe tener el formato owner/repo.');
        }
        const key = DOWNLOADS_CACHE_PREFIX + repo.toLowerCase();
        const cached = readDownloadsCache(storage, key);
        if (cached && now() - cached.savedAt < DOWNLOADS_CACHE_TTL_MS) return cached.value;

        try {
            const timeout = new AbortController();
            const timeoutId = setTimeout(() => timeout.abort(), 8000);
            let releases = [];
            let url = `${RELEASES_API}${encodeURIComponent(repo).replace('%2F', '/')}/releases?per_page=100&page=1`;
            const visitedUrls = new Set();

            try {
                while (url) {
                    if (visitedUrls.has(url) || visitedUrls.size >= 100) {
                        throw new Error('La paginación de GitHub Releases no terminó de forma segura.');
                    }
                    visitedUrls.add(url);
                    const response = await fetchImpl(url, {
                        headers: { Accept: 'application/vnd.github+json' },
                        signal: timeout.signal
                    });
                    if (!response.ok) throw new Error(`GitHub Releases respondió HTTP ${response.status}.`);
                    const page = await response.json();
                    if (!Array.isArray(page)) throw new TypeError('La respuesta de GitHub Releases no es una lista.');
                    releases = releases.concat(page);
                    const linkHeader = response.headers && response.headers.get('Link') || '';
                    const nextLink = linkHeader.split(',').find(link => /rel="next"/.test(link));
                    const nextUrl = nextLink && /<([^>]+)>/.exec(nextLink)?.[1];
                    if (nextUrl) {
                        const parsedNextUrl = new URL(nextUrl);
                        if (parsedNextUrl.origin !== 'https://api.github.com') {
                            throw new Error('GitHub Releases devolvió un enlace de paginación externo.');
                        }
                        url = parsedNextUrl.href;
                    } else {
                        url = '';
                    }
                }
            } finally {
                clearTimeout(timeoutId);
            }

            const total = releases.reduce((sum, release) => {
                if (!release || !Array.isArray(release.assets)) return sum;
                return release.assets.reduce((releaseSum, asset) => {
                    const count = asset && asset.download_count;
                    return Number.isSafeInteger(count) && count >= 0 ? releaseSum + count : releaseSum;
                }, sum);
            }, 0);
            if (!Number.isSafeInteger(total)) throw new RangeError('El total de descargas excede el rango admitido.');

            try {
                storage.setItem(key, JSON.stringify({ value: total, savedAt: now() }));
            } catch (error) {
                console.warn('No se pudo guardar la caché local de descargas de GitHub:', error);
            }
            return total;
        } catch (error) {
            console.warn('No se pudieron consultar las descargas públicas de GitHub:', error);
            return cached ? cached.value : null;
        }
    }

    function watchOnlineUsers(client, onCount, onStatus = () => {}) {
        if (!client || typeof client.channel !== 'function') {
            throw new TypeError('Se requiere un cliente Supabase para consultar Presence.');
        }
        if (typeof onCount !== 'function') throw new TypeError('onCount debe ser una función.');

        const presenceKey = typeof crypto.randomUUID === 'function'
            ? crypto.randomUUID()
            : `${Date.now()}-${Math.random().toString(36).slice(2)}`;
        const channel = client.channel('public:aurum-online', {
            config: { presence: { key: presenceKey } }
        });
        let stopped = false;

        channel
            .on('presence', { event: 'sync' }, () => {
                if (!stopped) onCount(Object.keys(channel.presenceState()).length);
            })
            .subscribe(async status => {
                if (stopped) return;
                onStatus(status);
                if (status === 'SUBSCRIBED') {
                    const { error } = await channel.track({ joined_at: new Date().toISOString() });
                    if (error) {
                        console.error('No se pudo registrar la presencia pública de Aurum Accounts:', error);
                        onStatus('CHANNEL_ERROR');
                    }
                } else if (status === 'CHANNEL_ERROR' || status === 'TIMED_OUT' || status === 'CLOSED') {
                    onCount(null);
                }
            });

        return async function stopWatching() {
            if (stopped) return;
            stopped = true;
            onCount(null);
            const result = await client.removeChannel(channel);
            if (result !== 'ok') throw new Error(`No se pudo cerrar el canal público de Presence: ${result}.`);
        };
    }

    window.AurumPublicStats = Object.freeze({ getReleaseDownloads, watchOnlineUsers });
})();
