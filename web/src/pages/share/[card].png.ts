import type { APIRoute } from 'astro'
import { cards, share } from '../../board/share'
export const getStaticPaths = () => Object.keys(cards).map(card => ({ params: { card } }))
export const GET: APIRoute = async ({ params }) => new Response(new Uint8Array(await share(params.card!)), { headers: { 'Content-Type': 'image/png' } })
