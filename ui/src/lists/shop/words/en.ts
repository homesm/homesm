// English words for the add field (lists/shop/read.ts): the usual sections'
// starter words, units, days and the words around a time.
import type { Words } from '../read';

const words: Words = {
  sections: {
    produce:
      'apple banana orange lemon lime pear grape berr strawberr raspberr blueberr cherr peach nectarine plum melon watermelon kiwi mango pineapple avocado tomato potato onion shallot garlic carrot cucumber lettuce salad rocket spinach pepper courgette zucchini aubergine eggplant broccoli cauliflower cabbage kale leek celery mushroom herb parsley basil coriander mint ginger fruit veg vegetable corn sweetcorn pumpkin squash radish beetroot asparagus bean_sprouts spring_onion',
    bakery: 'bread loaf roll bun baguette croissant toast bagel cake muffin pastry pastries bakery pretzel pita tortilla wrap scone brioche crumpet',
    meat: 'meat beef pork chicken turkey duck ham bacon sausage salami chorizo mince steak lamb veal fish salmon tuna cod haddock trout mackerel prawn shrimp mussel seafood',
    dairy: 'milk butter cheese yogurt yoghurt cream egg quark kefir mozzarella parmesan cheddar feta halloumi ricotta mascarpone margarine custard sour_cream cream_cheese',
    frozen: 'frozen fries pizza ice_cream ice_cubes fish_fingers frozen_peas',
    pantry:
      'pasta spaghetti penne noodle rice flour sugar salt oil vinegar sauce ketchup mustard mayo mayonnaise honey jam marmalade cereal muesli granola oat porridge bean lentil chickpea tin tinned soup spice stock yeast couscous quinoa olive breadcrumbs peanut_butter baking_powder olive_oil tomato_sauce tomato_paste',
    sweets: 'chocolate sweet candy biscuit cookie crisp snack nut almond cashew peanut popcorn gum crackers',
    drinks: 'water juice beer wine cider soda cola lemonade coffee tea drink sparkling_water tonic',
    household:
      'detergent softener bleach cleaner sponge foil tissue napkin battery batteries bulb candle matches bin_bags toilet_paper toilet_roll kitchen_roll cling_film washing_powder washing_up_liquid dish_soap dishwasher_tablets',
    care: 'shampoo conditioner soap toothpaste toothbrush floss deodorant razor lotion plaster tampon cotton sunscreen suncream medicine vitamin paracetamol ibuprofen shower_gel hand_cream body_lotion',
    baby: 'nappy nappies diaper wipes formula baby',
    pets: 'dog cat litter pet bird hamster',
  },
  units: 'pcs pc piece pieces pack packs packet packets bottle bottles can cans tin tins box boxes bag bags jar jars bunch bunches loaf loaves dozen litre litres liter liters gram grams kilo kilos lb lbs oz',
  today: 'today tonight',
  tomorrow: 'tomorrow tmrw',
  after: 'day_after_tomorrow',
  days: 'monday tuesday wednesday thursday friday saturday sunday',
  before: 'at on by',
  hours: "o'clock",
  short: 'mon tue wed thu fri sat sun',
  repeat: {
    daily: 'daily',
    weekly: 'weekly',
    monthly: 'monthly',
    yearly: 'yearly annually',
    every: 'every each',
    days: 'day days',
    weeks: 'week weeks',
    months: 'month months',
    years: 'year years',
  },
  lengths: { hours: 'h hr hrs hour hours', minutes: 'min mins minute minutes' },
};

export default words;
