// Hungarian words for the add field (lists/shop/read.ts).
import type { Words } from '../read';

const words: Words = {
  sections: {
    produce: "alma almá banán narancs mandarin citrom lime grapefruit körte körté szőlő szolo eper epret málna málná áfony ribizli szeder cseresznye cseresznyé meggy barack nektarin szilva szilvá dinnye dinnyé kiwi kivi mangó ananász avokádó füge fügé gránátalm paradicsom burgony krumpli batáta hagyma hagymá fokhagym répa répá uborka uborká saláta salátá rukkola rukkolá spenót sóska paprika papriká cukkini padlizsán brokkoli karfiol káposzta káposztá kelbimbó karalábé póréhagym zeller gomba gombá petrezsely bazsalikom koriander kapor snidling menta gyömbér zöldség gyümölcs kukorica kukoricá tök retek cékla céklá spárga spárgá zöldbab csíra csírá fehérrépa sárgarépa",
    bakery: "kenyér kenyer zsemle zsemlé zsömle zsömlé kifli bagett baguette croissant kalács pogácsa pogácsá pékáru péksütemény sütemény süti torta tortá pite pité rétes fánk briós toast perec lángos pita tortilla wrap bagel muffin bejgli kuglóf piskóta piskótá bukta buktá molnárka kakaós_csiga túrós_batyu",
    meat: "hús hus húsok húst csirke csirké csirkemell csirkecomb csirkeszárny csirkemáj marha marhá marhahús sertés disznó karaj tarja tarjá pulyka pulyká pulykamell pulykacomb kacsa kacsá kacsamell kacsacomb liba libá bárány borjú csülök máj májkrém májas pástétom sonka sonká szalonna szalonná bacon kolbász szalámi virsli párizsi parizer felvágott hurka hurká tepertő töpörtyű steak fasírt hal halat halak lazac tonhal pisztráng ponty hekk makréla hering szardíni garnéla garnélá kagyló kaviár filé",
    dairy: "tej tejet vaj vajat vajkrém sajt sajtkrém joghurt jogurt tejföl tejfol tejszín tejszin tejszínhab túró túró_rudi túrórudi tojás tojas kefir mozzarella mozzarellá parmezán trappista trappistá gouda feta fetá camembert cheddar ricotta mascarpone margarin puding mandulatej rizstej szójatej zabtej kókuszjoghurt",
    frozen: "fagyasztott mirelit mélyhűtött fagyi fagylalt jégkrém jégkocka jégkocká jég pizza pizzá hasábburgony sültkrumpli sült_krumpli halrudacska halrudacská fagyasztott_borsó fagyasztott_zöldborsó fagyasztott_zöldség fagyasztott_kukorica fagyasztott_gyümölcs fagyasztott_hal mirelit_borsó mirelit_zöldség",
    pantry: "tészta tésztá spagetti spaghetti makaróni penne fusilli tarhonya tarhonyá nokedli rizs liszt cukor cukrot só asztali_só tengeri_só jódozott_só bors olaj ecet ecetet citromlé citromsav szósz mártás ketchup kecsap mustár majonéz méz mézet lekvár dzsem müzli granola zabpehely kukoricapehely gabonapehely zabkása zabkásá bab lencse lencsé borsó csicseriborsó konzerv leves leveskocka leveskocká fűszer pirospaprika fűszerpaprika őrölt_paprika oregánó fahéj babérlevél kakukkfű majoránna kömény kurkuma vanília élesztő sütőpor szódabikarbóna pudingpor tejpor keményítő zselatin kuszkusz bulgur quinoa hajdina hajdiná köles gríz búzadara olívabogyó olajbogyó zsemlemorzsa zsemlemorzsá prézli mogyoróvaj kókusztej kókuszreszelék pesto paradicsompüré sűrített_paradicsom csemegeuborka savanyú_uborka ecetes_uborka savanyúság szerecsendió darált_mák babot mogyorókrém",
    sweets: "csoki csokoládé csokolade édesség cukorka cukork gumicukor medvecukor szaloncukor nyalóka nyalóká bonbon keksz háztartási_keksz nápolyi babapiskóta kréker chips csipsz ropi snack rágó rágógumi mogyoró dió kesudió dióbél mandula mandulá pisztácia pisztáciá mazsola mazsolá popcorn pattogatott_kukorica napraforgómag tökmag szotyi szotyola müzliszelet marcipán",
    drinks: "víz viz vizet ásványvíz szóda szódá szódavíz üdítő ital gyümölcslé almalé narancslé meggylé baracklé őszibaracklé paradicsomlé rostoslé szörp limonádé kóla kólá cola tonik kávé kave tea teát jegestea kakaó sör sört bor bort rozé pezsgő cider fröccs pálinka pálinká vodka vodká whisky likőr sörök borok narancslev almalev gyümölcstea teafilter kávékapszula",
    household: "mosószer mosópor mosógél mosókapszula mosókapszulá öblítő fehérítő hypo domestos tisztítószer tisztító súrolószer súrolópor vízkőoldó mosogatószer mosogatószivacs mosogatótabletta mosogatókapszula gépi_tabletta mosogatógép_tabletta mosogatógép_só regeneráló_só szivacs mosogatórongy felmosó seprű fólia fóliá alufólia folpack sütőpapír szalvéta szalvétá papírtörlő konyhai_törlő törlőpapír wc_papír vécépapír wécépapír toalettpapír zsebkendő papírzsebkendő szemeteszsák szemetes_zsák kukazsák kukás_zsák uzsonnászacskó fagyasztózacskó elem elemek ceruzaelem akkumulátor izzó villanykörte villanykörté gyertya gyertyá mécses gyufa gyufá öngyújtó légfrissítő rovarirtó desztillált_víz motorolaj kávéfilter",
    care: "sampon balzsam hajbalzsam szappan tusfürdő habfürdő fogkrém fogkefe fogkefé fogselyem szájvíz szájöblítő dezodor izzadásgátló borotva borotvá borotvapenge borotvahab testápoló kézkrém arckrém testkrém arcvíz arctonik testolaj naptej naptejet napkrém ragtapasz sebtapasz tapasz tampon intimbetét egészségügyi_betét tisztasági_betét vatta vattá vattakorong fültisztító gyógyszer vitamin tabletta tablettá fájdalomcsillapító lázcsillapító paracetamol ibuprofen algopyrin aszpirin orrspray hajlakk hajfesték körömlakk parfüm kontaktlencse",
    baby: "pelenka pelenká pelus popsitörlő törlőkendő bébiétel bébi tápszer cumi cumisüveg baba babá babakrém babaolaj popsikrém hintőpor",
    pets: "kutya kutyá kutyatáp kutyaeledel kutyakaja macska macská macskatáp macskaeledel macskakaja macskaalom cica cicá cicaalom eledel eleség jutalomfalat póráz madár hörcsög papagáj",
  },
  units: "db darab csomag csom csg üveg palack flakon doboz konzerv zacskó zacsi tasak zsák szatyor karton rekesz tubus pohár tábla csokor köteg fej szál szelet gerezd vekni tucat liter deci gramm deka dkg kiló kila kilo",
  today: "ma",
  tomorrow: "holnap",
  after: "holnapután holnaputan",
  days: "hétfő kedd szerda csütörtök péntek szombat vasárnap",
  before: "reggel délelőtt legkésőbb",
  hours: "óra órakor órára órától ora orakor h",
  short: "h k sze cs p szo v",
  repeat: {
    daily: "naponta naponként mindennap",
    weekly: "hetente hetenként",
    monthly: "havonta havonként",
    yearly: "évente évenként",
    every: "minden",
    days: "nap napon",
    weeks: "hét héten",
    months: "hónap hónapban",
    years: "év évben",
  },
  lengths: {
    hours: "h ó óra órát órás órán ora",
    minutes: "p min perc percet perces percig",
  },
};

export default words;
