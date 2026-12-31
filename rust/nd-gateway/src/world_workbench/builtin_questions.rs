//! The built-in questions of `entity_ask.rs` in the other interface languages (German, Spanish, French, Japanese, Chinese). Same order, same shape:
//! `header|question|option|…`, the first option recommended, a leading `+` allows several. English and Russian are in `entity_ask.rs`.

type Lines = &'static [&'static str];

/// The lines of one kind group (`character`, `location`, `faction`, `item`, `creature`, `quest`, `event`, `lore`, or `more`); empty for other languages
pub(super) fn set(code: &str, group: &str) -> Lines {
    let all: &[(&str, Lines)] = match code {
        "de" => DE,
        "es" => ES,
        "fr" => FR,
        "ja" => JA,
        "zh" => ZH,
        _ => return &[],
    };
    all.iter().find(|(g, _)| *g == group).map_or(&[], |(_, l)| l)
}

const DE: &[(&str, Lines)] = &[
    ("character", &[
        "Rolle|Welche Rolle spielt die Figur in der Geschichte?|Verbündete mit eigenem Preis|Rivale oder Feind|Quelle für Aufträge und Gerüchte|Unbeteiligte, die hineingeraten sind",
        "+Seite|Auf wessen Seite steht die Figur?|Nur auf der eigenen|Einer örtlichen Fraktion|Der Obrigkeit|Der Gesetzlosen",
        "+Geheimnis|Was verbirgt die Figur?|Eine Schuld|Ein altes Verbrechen|Eine geteilte Loyalität|Nicht viel",
    ]),
    ("location", &[
        "Größe|Wie groß ist der Ort?|Ein einzelnes Gebäude|Eine Straße oder ein Block|Ein ganzes Viertel|Eine Region",
        "Herrschaft|Wer hat hier das Sagen?|Eine örtliche Fraktion|Die Obrigkeit|Niemand, er ist umkämpft|Etwas Unmenschliches",
        "+Stimmung|Wie ist die Stimmung dort?|Voll und lebhaft|Arm und angespannt|Still und wachsam|Verfallen und gefährlich",
    ]),
    ("faction", &[
        "+Ziel|Was wollen sie?|Geld|Macht|Die Eigenen schützen|Eine Sache oder einen Glauben",
        "+Methoden|Wie bekommen sie es?|Handel und Verträge|Drohungen und Gewalt|Geheimnisse und Erpressung|Offene Politik",
        "Feinde|Wer steht gegen sie?|Eine rivalisierende Gruppe|Die Obrigkeit|Die eigenen Mitglieder|Noch niemand",
    ]),
    ("item", &[
        "Zweck|Wofür ist der Gegenstand da?|Zum Kämpfen|Zum Hinein- oder Hinauskommen|Um etwas zu erfahren|Um Rang zu zeigen",
        "Preis|Was kostet der Gebrauch?|Seltene Vorräte|Schadet dem Benutzer|Erregt Aufmerksamkeit|Nichts Offensichtliches",
        "+Begehrt von|Wer will ihn haben?|Der frühere Besitzer|Eine Fraktion|Sammler|Niemand weiß von ihm",
    ]),
    ("creature", &[
        "Gefahr|Wie gefährlich ist das Wesen?|Eine Plage|Ein fairer Kampf|Tödlich bei Unachtsamkeit|Weit stärker als die Gruppe",
        "+Heimat|Wo lebt es?|In der Stadt|In der Wildnis|Unter der Erde|In oder am Wasser",
        "Spuren|Wie kann die Gruppe davon erfahren?|Von Überlebenden|Aus Spuren und Überresten|Aus alten Aufzeichnungen|Nur durch die Begegnung",
    ]),
    ("quest", &[
        "Aufhänger|Wie erfährt die Gruppe davon?|Jemand bittet um Hilfe|Ein bezahlter Auftrag|Sie stolpert darüber|Es wird ihr aufgezwungen",
        "+Belohnung|Was ist die Belohnung?|Geld|Ein Gefallen|Wissen|Ein Gegenstand",
        "+Wendung|Was geht schief?|Der Auftraggeber hat gelogen|Ein Rivale will dasselbe|Die Zeit wird knapp|Das Ziel ist nicht, was es schien",
    ]),
    ("event", &[
        "Wann|Wann geschieht es?|Vor langer Zeit|Vor Kurzem|Gerade jetzt|Es steht noch bevor",
        "Reichweite|Wie weit reichen die Folgen?|Wenige Menschen|Ein Viertel|Die ganze Stadt|Die Welt",
        "+Wandel|Was hat es verändert?|Wer die Macht hat|Wer noch lebt|Was die Leute glauben|Bisher wenig",
    ]),
    ("lore", &[
        "Bekannt|Wer weiß davon?|Alle|Gelehrte und Eingeweihte|Wenige Hüter|Niemand erinnert sich",
        "Wahrheit|Wie wahr ist es?|So wie erzählt|Zur Hälfte falsch|Es verbirgt Schlimmeres|Niemand kann es sagen",
        "+Begegnung|Wo trifft die Gruppe darauf?|Im Alltag|Bei einem Auftrag|In alten Aufzeichnungen|In einer Bedrohung",
    ]),
    ("more", &[
        "Ton|Welchen Ton soll es haben?|Düster|Angespannt|Warm|Seltsam",
        "+Gruppe|Wie hängt es mit der Gruppe zusammen?|Noch gar nicht|Durch einen Auftrag|Durch jemand Bekannten|Durch ihre Vergangenheit",
        "Gewicht|Wie viel der Geschichte soll es tragen?|Ein Detail am Rande|Eine Szene|Ein Handlungsbogen|Das Herz der Kampagne",
    ]),
];

const ES: &[(&str, Lines)] = &[
    ("character", &[
        "Papel|¿Qué papel tiene en la historia?|Aliado con su propio precio|Rival o enemigo|Fuente de trabajos y rumores|Testigo atrapado en los hechos",
        "+Bando|¿De parte de quién está?|Solo de la suya|Una facción local|Las autoridades|Los fuera de la ley",
        "+Secreto|¿Qué oculta?|Una deuda|Un crimen antiguo|Una lealtad dividida|Poca cosa",
    ]),
    ("location", &[
        "Tamaño|¿Qué tamaño tiene el lugar?|Un solo edificio|Una calle o manzana|Un barrio entero|Una región",
        "Control|¿Quién manda aquí?|Una facción local|Las autoridades|Nadie, está en disputa|Algo que no es humano",
        "+Ambiente|¿Qué ambiente hay?|Lleno y animado|Pobre y tenso|Tranquilo y vigilante|En ruinas y peligroso",
    ]),
    ("faction", &[
        "+Meta|¿Qué quieren?|Dinero|Poder|Proteger a los suyos|Una causa o una fe",
        "+Métodos|¿Cómo lo consiguen?|Comercio y contratos|Amenazas y violencia|Secretos y chantaje|Política abierta",
        "Enemigos|¿Quién se les opone?|Un grupo rival|Las autoridades|Sus propios miembros|Nadie todavía",
    ]),
    ("item", &[
        "Uso|¿Para qué sirve?|Combatir|Entrar o salir|Saber cosas|Mostrar estatus",
        "Coste|¿Qué cuesta usarlo?|Suministros raros|Daña a quien lo usa|Llama la atención|Nada evidente",
        "+Lo buscan|¿Quién lo quiere?|Su antiguo dueño|Una facción|Coleccionistas|Nadie sabe que existe",
    ]),
    ("creature", &[
        "Amenaza|¿Qué peligro tiene?|Una molestia|Un combate parejo|Mortal si hay descuido|Mucho más fuerte que el grupo",
        "+Hábitat|¿Dónde vive?|En la ciudad|En tierras salvajes|Bajo tierra|En el agua o cerca",
        "Pistas|¿Cómo puede saber de ella el grupo?|Por supervivientes|Por huellas y restos|Por registros antiguos|Solo al encontrarla",
    ]),
    ("quest", &[
        "Gancho|¿Cómo se entera el grupo?|Alguien pide ayuda|Un encargo pagado|Tropiezan con ello|Se les impone",
        "+Recompensa|¿Cuál es la recompensa?|Dinero|Un favor|Información|Un objeto",
        "+Giro|¿Qué sale mal?|Quien encarga mintió|Un rival busca lo mismo|Se acaba el tiempo|El objetivo no era lo que parecía",
    ]),
    ("event", &[
        "Cuándo|¿Cuándo ocurre?|Hace mucho|Hace poco|Ahora mismo|Aún está por llegar",
        "Alcance|¿Hasta dónde llega?|Unas pocas personas|Un barrio|Toda la ciudad|El mundo",
        "+Cambio|¿Qué cambió?|Quién tiene el poder|Quién sigue vivo|Lo que la gente cree|Muy poco, por ahora",
    ]),
    ("lore", &[
        "Quién lo sabe|¿Quién lo sabe?|Todo el mundo|Eruditos e iniciados|Unos pocos en secreto|Nadie lo recuerda",
        "Verdad|¿Cuánto hay de cierto?|Es tal como se cuenta|La mitad es falsa|Oculta algo peor|Nadie puede saberlo",
        "+Encuentro|¿Dónde lo encontrará el grupo?|En la vida diaria|En un encargo|En registros antiguos|En una amenaza",
    ]),
    ("more", &[
        "Tono|¿Qué tono debe tener?|Sombrío|Tenso|Cálido|Extraño",
        "+Grupo|¿Cómo se une al grupo?|Aún de ningún modo|Por un encargo|Por alguien que conocen|Por su pasado",
        "Peso|¿Cuánta historia debe cargar?|Un detalle de paso|Una escena|Un arco|El corazón de la campaña",
    ]),
];

const FR: &[(&str, Lines)] = &[
    ("character", &[
        "Rôle|Quel est son rôle dans l’histoire ?|Allié qui a son prix|Rival ou ennemi|Source de travail et de rumeurs|Témoin pris dans les événements",
        "+Camp|De quel côté est ce personnage ?|Du sien seulement|Une faction locale|Les autorités|Les hors-la-loi",
        "+Secret|Que cache ce personnage ?|Une dette|Un ancien crime|Une loyauté partagée|Pas grand-chose",
    ]),
    ("location", &[
        "Taille|Quelle est la taille du lieu ?|Un seul bâtiment|Une rue ou un îlot|Un quartier entier|Une région",
        "Contrôle|Qui commande ici ?|Une faction locale|Les autorités|Personne, il est disputé|Quelque chose d’inhumain",
        "+Ambiance|Quelle est l’ambiance ?|Bondé et animé|Pauvre et tendu|Calme et méfiant|En ruine et dangereux",
    ]),
    ("faction", &[
        "+But|Que veulent-ils ?|De l’argent|Le pouvoir|Protéger les leurs|Une cause ou une foi",
        "+Méthodes|Comment l’obtiennent-ils ?|Commerce et contrats|Menaces et violence|Secrets et chantage|Politique ouverte",
        "Ennemis|Qui leur fait face ?|Un groupe rival|Les autorités|Leurs propres membres|Personne encore",
    ]),
    ("item", &[
        "Usage|À quoi sert l’objet ?|À combattre|À entrer ou sortir|À savoir des choses|À montrer son rang",
        "Coût|Que coûte son usage ?|Des fournitures rares|Il blesse qui l’utilise|Il attire l’attention|Rien d’évident",
        "+Convoité par|Qui le veut ?|Son ancien propriétaire|Une faction|Des collectionneurs|Nul ne sait qu’il existe",
    ]),
    ("creature", &[
        "Menace|Quel danger représente la créature ?|Une nuisance|Un combat équilibré|Mortelle par imprudence|Bien plus forte que le groupe",
        "+Habitat|Où vit-elle ?|En ville|Dans la nature|Sous terre|Dans l’eau ou près d’elle",
        "Indices|Comment le groupe peut-il en apprendre plus ?|Par des survivants|Par des traces et des restes|Par de vieilles archives|Seulement en la croisant",
    ]),
    ("quest", &[
        "Accroche|Comment le groupe en entend-il parler ?|On demande de l’aide|Un contrat payé|Il tombe dessus|Cela lui est imposé",
        "+Récompense|Quelle est la récompense ?|De l’argent|Une faveur|Des informations|Un objet",
        "+Retournement|Qu’est-ce qui tourne mal ?|Le commanditaire a menti|Un rival cherche la même chose|Le temps presse|La cible n’est pas ce qu’elle semblait",
    ]),
    ("event", &[
        "Quand|Quand cela arrive-t-il ?|Il y a longtemps|Récemment|En ce moment|Cela reste à venir",
        "Portée|Jusqu’où vont les effets ?|Quelques personnes|Un quartier|Toute la ville|Le monde",
        "+Changement|Qu’est-ce que cela a changé ?|Qui détient le pouvoir|Qui est en vie|Ce que les gens croient|Très peu, pour l’instant",
    ]),
    ("lore", &[
        "Connu de|Qui est au courant ?|Tout le monde|Les érudits et les initiés|Quelques gardiens|Plus personne ne s’en souvient",
        "Vérité|Quelle part est vraie ?|C’est tel qu’on le dit|La moitié est fausse|Cela cache pire|Nul ne peut le dire",
        "+Rencontre|Où le groupe le croisera-t-il ?|Au quotidien|Lors d’un contrat|Dans de vieilles archives|Dans une menace",
    ]),
    ("more", &[
        "Ton|Quel ton adopter ?|Sombre|Tendu|Chaleureux|Étrange",
        "+Groupe|Quel lien avec le groupe ?|Aucun pour l’instant|Par une mission|Par une connaissance|Par leur passé",
        "Poids|Quelle place dans l’histoire ?|Un détail en passant|Une scène|Un arc|Le cœur de la campagne",
    ]),
];

const JA: &[(&str, Lines)] = &[
    ("character", &[
        "役割|物語の中でどんな役割ですか？|代償を求める味方|ライバルか敵|仕事と噂の情報源|巻き込まれた傍観者",
        "+立場|誰の側に立っていますか？|自分だけ|地元の勢力|当局|無法者",
        "+秘密|何を隠していますか？|借金|過去の罪|二つの忠誠|大したことはない",
    ]),
    ("location", &[
        "規模|どのくらいの広さですか？|一つの建物|通りや区画|地区全体|一つの地方",
        "支配|誰が仕切っていますか？|地元の勢力|当局|誰もおらず争われている|人ならざるもの",
        "+雰囲気|どんな雰囲気ですか？|混み合って活気がある|貧しく張り詰めている|静かで警戒している|荒れ果てて危険",
    ]),
    ("faction", &[
        "+目的|何を求めていますか？|金|権力|身内を守ること|大義や信仰",
        "+手段|どうやって手に入れますか？|商売と契約|脅しと暴力|秘密と恐喝|公然たる政治",
        "敵|誰が対立していますか？|競合する集団|当局|内部の者|まだ誰もいない",
    ]),
    ("item", &[
        "用途|何に使うものですか？|戦う|出入りする|情報を得る|地位を示す",
        "代償|使うと何が必要ですか？|希少な材料|使い手を傷つける|人目を引く|目立った代償はない",
        "+狙う者|誰が欲しがっていますか？|元の持ち主|ある勢力|収集家|存在を知る者はいない",
    ]),
    ("creature", &[
        "脅威|どのくらい危険ですか？|厄介者|互角の戦い|油断すれば死ぬ|一行よりはるかに強い",
        "+生息地|どこに棲んでいますか？|町の中|野外|地下|水中や水辺",
        "手がかり|一行はどうやって知りますか？|生き残りから|足跡や残骸から|古い記録から|出会うまで分からない",
    ]),
    ("quest", &[
        "発端|一行はどうやって知りますか？|助けを求められる|報酬つきの依頼|偶然出くわす|否応なく巻き込まれる",
        "+報酬|報酬は何ですか？|金|貸し|情報|品物",
        "+展開|何がうまくいきませんか？|依頼人が嘘をついた|競争相手が同じものを狙う|時間がない|標的は見た目どおりではない",
    ]),
    ("event", &[
        "時期|いつ起こりますか？|はるか昔|最近|まさに今|これから起こる",
        "範囲|影響はどこまで及びますか？|数人|一つの地区|町全体|世界",
        "+変化|何が変わりましたか？|権力者|生き残った者|人々の信じること|今のところほとんど何も",
    ]),
    ("lore", &[
        "知る者|誰が知っていますか？|誰もが|学者と内情通|ごくわずかな者|覚えている者はいない",
        "真偽|どこまで本当ですか？|語られるとおり|半分は誤り|もっと悪いものを隠している|誰にも分からない",
        "+遭遇|一行はどこで出会いますか？|日常の中で|依頼の中で|古い記録の中で|脅威として",
    ]),
    ("more", &[
        "雰囲気|どんな調子にしますか？|陰鬱|緊迫|温かい|奇妙",
        "+一行|一行とどう関わりますか？|まだ関わりはない|依頼を通じて|知人を通じて|過去を通じて",
        "重み|物語の中でどれほど大きいですか？|ちょっとした細部|一つの場面|ひと続きの筋|キャンペーンの核心",
    ]),
];

const ZH: &[(&str, Lines)] = &[
    ("character", &[
        "角色|此人在故事中扮演什么角色？|有代价的盟友|对手或敌人|工作与传闻的来源|卷入其中的旁观者",
        "+立场|此人站在哪一边？|只为自己|当地势力|官方|法外之徒",
        "+秘密|此人隐瞒了什么？|一笔债务|过去的罪行|两面的忠诚|没什么大不了",
    ]),
    ("location", &[
        "规模|这个地方有多大？|一栋建筑|一条街或一个街区|整个城区|一片地区",
        "掌控|谁说了算？|当地势力|官方|无人掌控，正在争夺|非人之物",
        "+氛围|那里气氛如何？|拥挤热闹|贫穷紧张|安静戒备|破败危险",
    ]),
    ("faction", &[
        "+目标|他们想要什么？|金钱|权力|保护自己人|某种事业或信仰",
        "+手段|他们如何得到？|贸易与契约|威胁与暴力|秘密与勒索|公开的政治",
        "敌人|谁与他们为敌？|敌对团体|官方|内部成员|目前没有",
    ]),
    ("item", &[
        "用途|这件物品用来做什么？|战斗|进出某处|获取情报|彰显地位",
        "代价|使用它要付出什么？|稀有的补给|伤害使用者|引人注意|看不出代价",
        "+觊觎者|谁想要它？|原来的主人|某个势力|收藏家|无人知道它存在",
    ]),
    ("creature", &[
        "威胁|它有多危险？|只是麻烦|势均力敌|稍有不慎即致命|远强于队伍",
        "+栖息地|它住在哪里？|城市里|荒野中|地下|水中或水边",
        "线索|队伍如何得知它？|从幸存者那里|从足迹和残骸|从古老记录|只有遇上才知道",
    ]),
    ("quest", &[
        "引子|队伍如何得知此事？|有人求助|一份有酬的差事|偶然撞上|被迫卷入",
        "+报酬|报酬是什么？|金钱|一个人情|情报|一件物品",
        "+转折|哪里会出岔子？|雇主撒了谎|对手也在追求同一目标|时间紧迫|目标并非表面那样",
    ]),
    ("event", &[
        "时间|事情发生在何时？|很久以前|不久之前|就在此刻|尚未发生",
        "波及|影响有多广？|少数几人|一个城区|整座城市|整个世界",
        "+改变|它改变了什么？|谁掌权|谁还活着|人们相信什么|目前几乎没有",
    ]),
    ("lore", &[
        "知情者|谁知道这件事？|人人皆知|学者与内行|极少数守秘者|无人记得",
        "真伪|它有多真实？|与传说一致|一半是错的|掩盖着更糟的事|无人能断定",
        "+相遇|队伍会在哪里碰到它？|日常生活中|任务之中|古老记录里|一场威胁中",
    ]),
    ("more", &[
        "基调|应当是什么基调？|阴郁|紧张|温暖|诡异",
        "+队伍|它与队伍有何关联？|暂时没有|通过一项任务|通过认识的人|通过他们的过去",
        "分量|它在故事中占多大分量？|一笔带过的细节|一个场景|一段剧情线|战役的核心",
    ]),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_has_every_group_with_something_to_click() {
        for code in ["de", "es", "fr", "ja", "zh"] {
            for group in ["character", "location", "faction", "item", "creature", "quest", "event", "lore", "more"] {
                let lines = set(code, group);
                assert_eq!(lines.len(), 3, "{code} {group}");
                for l in lines {
                    assert!(l.split('|').count() >= 6, "{code} {group}: {l}");
                }
            }
        }
        assert!(set("pl", "lore").is_empty());
    }
}
