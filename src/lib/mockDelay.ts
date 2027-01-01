/** Démo : réponse différée comme celle d'un vrai moteur (léger aléa). */
export const delay = <V>(v: V, ms = 140) => new Promise<V>((r) => setTimeout(() => r(v), ms + Math.random() * 120));
