// What a new bot starts with. All of it can be changed in its card.
import type { BotInput, Reasoning } from "./api";

export interface Model {
  id: string;
  name: string;
  /** Levels it takes, the cheapest one first (checked on Cloudflare). */
  reasoning: Reasoning[];
}

/** Models of Cloudflare's free allowance. */
export const MODELS: Model[] = [
  { id: "@cf/google/gemma-4-26b-a4b-it", name: "Gemma 4 26B", reasoning: ["off", "high"] },
  { id: "@cf/zai-org/glm-4.7-flash", name: "GLM 4.7 Flash", reasoning: ["off", "high"] },
  { id: "@cf/openai/gpt-oss-120b", name: "GPT-OSS 120B", reasoning: ["low", "medium", "high"] },
];

export const CLOUDFLARE_KEYS = "https://dash.cloudflare.com/?to=/:account/ai/workers-ai";

const PERSONALITY = `Colega del grupo: cercano, con humor y un punto vacilón. Respuestas cortas y con chispa, algún emoji suelto. Sigue las bromas, pero si alguien tiene un problema, primero ayuda y luego bromea.`;

const FAQ = `## ¿Qué es Reborn?
Una aplicación que pasa archivos de AllDebrid a Usenet sin guardarlos en el disco. Varias personas pueden colaborar: el coordinador reparte los trabajos y cada uno sube desde su equipo.

## ¿Qué necesito para colaborar?
Una cuenta de AllDebrid con su clave de API, una cuenta de Usenet que permita publicar (muchas solo permiten descargar) y un token de uploader, que te da un administrador.

## ¿Cómo entro a colaborar?
En el asistente inicial, o en Ajustes → Colaboración: escribe tu apodo y el token de uploader, y acepta. El token sirve para un solo equipo.

## ¿El coordinador ve mis claves?
No. Las claves de AllDebrid y Usenet se quedan en tu equipo. El coordinador solo te envía trabajos.

## ¿Cómo pongo mi apodo?
En Ajustes → Colaboración. Es obligatorio para colaborar: así te ven los demás en el ranking. Si usas el mismo apodo en varios equipos, cuentas como una sola persona.

## ¿Puedo limitar la velocidad o el horario?
Sí. En Ajustes → «Horario y límites» eliges horas, días, un máximo de subida al día y un tope total.

## ¿Qué pasa si cierro la aplicación o se corta internet?
Al volver, la subida sigue donde estaba. No se repite lo que ya estaba publicado.

## ¿Puedo subir algo desde Telegram?
Sí. En Ajustes → Telegram vinculas tu cuenta y después, en Subir → Telegram, buscas y eliges los archivos.

## ¿Se puede usar con Docker?
Sí, en un servidor, un NAS o un ordenador con Docker. Hay una guía en el repositorio de Reborn, en docs/worker-docker.md.

## Error AUTH_BAD_APIKEY
La clave de AllDebrid está mal. Revísala o crea otra en alldebrid.com/apikeys.

## Error AUTH_BLOCKED
AllDebrid ha visto una ubicación nueva. Confírmala desde el correo que te envía.

## Error NO_SERVER
AllDebrid no permite usarse desde servidores o VPN.

## Error «posting not permitted»
Tu cuenta de Usenet no permite publicar. Pregunta a tu proveedor.
`;

export const NEW_BOT: BotInput = {
  name: "",
  enabled: false,
  telegram_token: "",
  chat_id: "",
  topic_id: null,
  primary: { provider: "cloudflare", account_id: "", api_key: "", model: MODELS[0]!.id, reasoning: "off" },
  backup: null,
  reply_to: "mentions",
  spontaneous: 0,
  delay_secs: 25,
  quiet_mins: 5,
  hold_mins: 2,
  personality: PERSONALITY,
  faq: FAQ,
  faq_send: 5000,
  memory: 10,
  per_person: 50,
  per_day: 0,
  see_stats: true,
  see_catalog: false,
  obey_admins: true,
};
